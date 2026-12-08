//! Opt-in endpoint collection, independent of live subscribers. A bounded,
//! process-lifetime prefix of validated JSONL bytes, not a durable event store.
use base64::Engine;
use protocol::interfaces::broker::{CollectionInfo, CollectionStop, Reply};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::Mutex,
};

struct Journal {
    file: File,
    info: CollectionInfo,
}
pub struct Collector {
    journal: Mutex<Option<Journal>>,
    changed: tokio::sync::watch::Sender<()>,
}
impl Collector {
    pub fn new() -> Self {
        Self {
            journal: Mutex::new(None),
            changed: tokio::sync::watch::channel(()).0,
        }
    }
    pub fn info(&self) -> Option<CollectionInfo> {
        self.journal
            .lock()
            .expect("collection")
            .as_ref()
            .map(|j| j.info.clone())
    }
    pub fn configure(
        &self,
        directory: &Path,
        enabled: bool,
        max_bytes: u64,
    ) -> Result<Option<CollectionInfo>, &'static str> {
        let mut journal = self.journal.lock().expect("collection");
        if !enabled {
            *journal = None;
            self.changed.send_replace(());
            return Ok(None);
        }
        if let Some(j) = journal.as_ref() {
            return if j.info.max_bytes == max_bytes {
                Ok(Some(j.info.clone()))
            } else {
                Err("collection_conflict")
            };
        }
        // Anonymous file: private, no pathname to leak or leave behind on crash.
        let file = tempfile::tempfile_in(directory)
            .and_then(|file| {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
                Ok(file)
            })
            .map_err(|error| {
                crate::report_io("collection_storage_failed", &error, Default::default());
                "collection_unavailable"
            })?;
        let info = CollectionInfo {
            collection_id: uuid::Uuid::new_v4().to_string().parse().expect("UUID"),
            max_bytes,
            retained_bytes: 0,
            observed_records: 0,
            dropped_records: 0,
            stopped: None,
        };
        *journal = Some(Journal {
            file,
            info: info.clone(),
        });
        self.changed.send_replace(());
        Ok(Some(info))
    }
    pub fn close(&self) {
        *self.journal.lock().expect("collection") = None;
        self.changed.send_replace(());
    }
    pub fn append(&self, bytes: &[u8]) {
        let mut guard = self.journal.lock().expect("collection");
        let Some(j) = guard.as_mut() else { return };
        j.info.observed_records += 1;
        if j.info.stopped.is_none() {
            if bytes.len() as u64 > j.info.max_bytes - j.info.retained_bytes {
                j.info.stopped = Some(CollectionStop::Limit);
            } else {
                let offset = j.info.retained_bytes;
                match j
                    .file
                    .seek(SeekFrom::Start(offset))
                    .and_then(|_| j.file.write_all(bytes))
                {
                    Ok(()) => j.info.retained_bytes += bytes.len() as u64,
                    Err(error) => {
                        // Never expose a partial record as collected data.
                        j.info.stopped = Some(CollectionStop::WriteFailed);
                        crate::report_io("collection_write_failed", &error, Default::default());
                        if let Err(error) = j.file.set_len(offset) {
                            crate::report_io(
                                "collection_rollback_failed",
                                &error,
                                Default::default(),
                            );
                        }
                    }
                }
            }
        }
        if j.info.stopped.is_some() {
            j.info.dropped_records += 1;
        }
        self.changed.send_replace(());
    }
    fn snapshot(
        &self,
        id: &protocol::TraceId,
        offset: u64,
        max_bytes: u32,
    ) -> Result<(CollectionInfo, Vec<u8>), &'static str> {
        let mut guard = self.journal.lock().expect("collection");
        let j = guard.as_mut().ok_or("collection_disabled")?;
        if &j.info.collection_id != id {
            return Err("collection_changed");
        }
        if offset > j.info.retained_bytes {
            return Err("invalid_cursor");
        }
        let mut bytes =
            vec![0; std::cmp::min(j.info.retained_bytes - offset, max_bytes as u64) as usize];
        j.file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| j.file.read_exact(&mut bytes))
            .map_err(|error| {
                crate::report_io("collection_read_failed", &error, Default::default());
                "collection_unavailable"
            })?;
        Ok((j.info.clone(), bytes))
    }
    pub async fn read(
        &self,
        target_id: &str,
        id: &protocol::TraceId,
        offset: u64,
        max_bytes: u32,
        wait_ms: u32,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> Reply {
        let mut changed = self.changed.subscribe();
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms as u64);
        loop {
            let (info, bytes) = match self.snapshot(id, offset, max_bytes) {
                Ok(s) => s,
                Err(code) => return failure(code),
            };
            if !bytes.is_empty()
                || info.stopped.is_some()
                || *stop.borrow()
                || stop.has_changed().is_err()
                || tokio::time::Instant::now() >= deadline
            {
                return Reply::CollectionRead {
                    target_id: target_id.into(),
                    offset,
                    next_offset: offset + bytes.len() as u64,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                    collection: info,
                };
            }
            tokio::select! {
                _=changed.changed()=>{},
                _=stop.changed()=>{},
                _=tokio::time::sleep_until(deadline)=>{},
            }
        }
    }
}
pub fn failure(code: &str) -> Reply {
    Reply::Error {
        code: code.into(),
        effects_uncertain: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::interfaces::broker::CollectionStop;

    #[test]
    fn disabled_does_not_allocate_and_enabling_is_idempotent_but_bounds_conflict() {
        let root = tempfile::tempdir().unwrap();
        let collector = Collector::new();
        collector.append(b"ignored\n");
        assert!(collector.info().is_none());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        let first = collector
            .configure(root.path(), true, 128)
            .unwrap()
            .unwrap();
        collector.append(b"retained\n");
        let repeated = collector
            .configure(root.path(), true, 128)
            .unwrap()
            .unwrap();
        assert_eq!(first.collection_id, repeated.collection_id);
        assert_eq!(repeated.retained_bytes, 9);
        assert_eq!(
            collector.configure(root.path(), true, 256).unwrap_err(),
            "collection_conflict"
        );
        // Anonymous backing file has private permissions and no persistent name.
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            collector
                .journal
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .file
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        collector.configure(root.path(), false, 128).unwrap();
        assert!(collector.info().is_none());
    }

    #[test]
    fn failed_storage_creation_does_not_enable_collection() {
        let root = tempfile::tempdir().unwrap();
        let collector = Collector::new();
        assert_eq!(
            collector
                .configure(&root.path().join("missing"), true, 128)
                .unwrap_err(),
            "collection_unavailable"
        );
        assert!(collector.info().is_none());
    }

    #[test]
    fn write_failure_keeps_confirmed_prefix_and_marks_every_later_record_dropped() {
        let root = tempfile::tempdir().unwrap();
        let collector = Collector::new();
        let id = collector
            .configure(root.path(), true, 128)
            .unwrap()
            .unwrap()
            .collection_id;
        collector.append(b"first\n");
        let readonly = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        std::fs::write(readonly.path(), b"first\n").unwrap();
        collector.journal.lock().unwrap().as_mut().unwrap().file =
            File::open(readonly.path()).unwrap();
        collector.append(b"second\n");
        collector.append(b"third\n");
        let (info, data) = collector.snapshot(&id, 0, 128).unwrap();
        assert_eq!(data, b"first\n");
        assert_eq!(info.retained_bytes, 6);
        assert_eq!(info.observed_records, 3);
        assert_eq!(info.dropped_records, 2);
        assert!(matches!(info.stopped, Some(CollectionStop::WriteFailed)));
    }
}
