//! Durable prompt recovery and optional Gateway-owned output replay.
use crate::session::{self, Error};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio_util::sync::CancellationToken;

fn failure(phase:&str,path:&Path,error:&std::io::Error,forwarded:bool) -> Error {
    Error::io("recovery_storage_unavailable",forwarded,phase,Some(path),error)
}
// Independent of phone channel lifetime: stopping a waiter or reconnecting must
// not make another slot available while the native owner is still alive.
const MAX_NATIVE_OWNERS: usize = 256;
const MAX_COLLECTORS: usize = 256;
pub fn key(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn atomic(path: &Path, value: &Value) -> std::io::Result<()> {
    let temporary = path.with_extension("new");
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&temporary)?;
    serde_json::to_writer(&mut f, value)?;
    f.write_all(b"\n")?;
    f.sync_all()?;
    fs::rename(temporary, path)?;
    File::open(path.parent().unwrap())?.sync_all()
}
pub struct Recovery {
    directory: PathBuf,
    _lock: File,
    calls: Mutex<BTreeMap<String, Weak<tokio::sync::Mutex<()>>>>,
    feeds: Mutex<BTreeMap<String, Arc<Feed>>>,
    native_calls: Arc<Semaphore>,
    collectors: Arc<Semaphore>,
}
impl Recovery {
    pub fn open(directory: PathBuf) -> std::io::Result<Arc<Self>> {
        fs::create_dir_all(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        use std::os::fd::AsRawFd;
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(directory.join("owner.lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(std::io::Error::other(
                "Gateway recovery directory already owned",
            ));
        }
        Ok(Arc::new(Self {
            directory,
            _lock: lock,
            calls: Mutex::new(BTreeMap::new()),
            feeds: Mutex::new(BTreeMap::new()),
            native_calls: Arc::new(Semaphore::new(MAX_NATIVE_OWNERS)),
            collectors: Arc::new(Semaphore::new(MAX_COLLECTORS)),
        }))
    }
    pub fn native_permit(&self) -> Result<OwnedSemaphorePermit, Error> {
        self.native_calls.clone().try_acquire_owned()
            .map_err(|_| Error::new("native_capacity_unavailable", false))
    }
    pub fn collector_permit(&self) -> Result<OwnedSemaphorePermit, Error> {
        self.collectors.clone().try_acquire_owned()
            .map_err(|_| Error::new("collector_capacity_unavailable", false))
    }
    /// The detached task remains alive when its phone disconnects. Same request
    /// identity joins the same call or returns the durable native reply.
    pub async fn call(self: Arc<Self>, path: PathBuf, frame: Value) -> Result<Value, Error> {
        // Bound native owners including those waiting for an identical call's
        // lock. Capacity rejection cannot prove a previous attempt undelivered.
        let _permit = self.native_permit().map_err(|mut error| {
            error.forwarded = true;
            error
        })?;
        let identity = frame
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::new("request_identity_missing", false))?;
        let name = key(format!("{}\0{identity}", path.display()).as_bytes());
        let lock = {
            let mut calls = self.calls.lock().unwrap();
            calls.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = calls.get(&name).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                calls.insert(name.clone(), Arc::downgrade(&lock));
                lock
            }
        };
        let _guard = lock.lock().await;
        let file = self.directory.join(format!("call-{name}.json"));
        let mut receipt = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                .map_err(|error| Error::boundary("recovery_storage_unavailable",true,"receipt_decode",json!({"resource_key":key(file.as_os_str().as_encoded_bytes()),"category":format!("{:?}",error.classify()),"line":error.line(),"column":error.column(),"bytes":bytes.len()})))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let value = json!({"frame":frame,"forwarded":false});
                atomic(&file, &value).map_err(|error| failure("receipt_create",&file,&error,false))?;
                value
            }
            Err(error) => return Err(failure("receipt_read",&file,&error,true)),
        };
        // Older receipts predate write-ahead delivery tracking. Absence of the
        // marker is not evidence that their native request was never sent.
        let previously_forwarded = receipt["forwarded"] != false;
        if receipt["frame"] != frame {
            return Err(Error::new("request_identity_conflict", previously_forwarded));
        }
        if let Some(reply) = receipt.get("reply") {
            return Ok(reply.clone());
        }
        // Commit before writing, not after an uncertain exchange: the process
        // may die before it has any opportunity to save that exchange's result.
        let result = async {
            let mut reader = session::open_before_write(&path, &frame, || {
                receipt["forwarded"] = json!(true);
                atomic(&file, &receipt).map_err(|error| failure("receipt_delivery_intent",&file,&error,previously_forwarded))
            }).await?;
            session::reply(&mut reader).await
        }.await;
        let reply = result.map_err(|mut error: Error| {
            error.forwarded |= previously_forwarded;
            error.correlate(&path,&frame)
        })?;
        if reply["failure"].is_null() && reply["process"]["exit_code"] == 0 {
            receipt["reply"] = reply.clone();
            atomic(&file, &receipt)
                .map_err(|error| failure("receipt_save_reply",&file,&error,true))?;
        } else if previously_forwarded {
            // A failure of this recovery attempt cannot reject an earlier
            // possibly delivered attempt. Keep the unmodified native evidence.
            let mut error = Error::new("submission_outcome_unresolved", true);
            error.native_reply = Some(reply);
            return Err(error);
        }
        Ok(reply)
    }
    pub async fn confirmed(self: Arc<Self>, path: PathBuf, identity: String) -> Result<(), Error> {
        let name = key(format!("{}\0{identity}", path.display()).as_bytes());
        let lock = {
            let mut calls = self.calls.lock().unwrap();
            if let Some(lock) = calls.get(&name).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                calls.insert(name.clone(), Arc::downgrade(&lock));
                lock
            }
        };
        let _guard = lock.lock().await;
        let file = self.directory.join(format!("call-{name}.json"));
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(failure("receipt_remove",&file,&error,false)),
        }
        Ok(())
    }
    pub fn feed(
        self: &Arc<Self>,
        routes: &BTreeMap<String, PathBuf>,
        session: &str,
        client: &str,
    ) -> Result<Arc<Feed>, Error> {
        crate::watch::validate_subscription(routes, session, client)?;
        let name = key(format!("{client}\0{session}").as_bytes());
        let mut feeds = self.feeds.lock().unwrap();
        feeds.retain(|_, feed| feed.state.borrow()["fatal"] != true);
        if let Some(feed) = feeds.get(&name) {
            if feed.stop.is_cancelled() {
                return Err(Error::new("collector_stopping", false));
            }
            return Ok(feed.clone());
        }
        let permit = self.collector_permit()?;
        let feed = Arc::new(Feed::open(self.directory.join(format!("feed-{name}")))?);
        feeds.insert(name, feed.clone());
        let (routes, session, client) = (routes.clone(), session.to_owned(), client.to_owned());
        let owner = feed.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let mut delay = 1;
            loop {
                let (send, mut receive) = tokio::sync::mpsc::channel(8);
                let stream = uuid::Uuid::new_v4().to_string().parse().unwrap();
                let collect = crate::watch::subscribe(&routes, stream, &session, &client, &send);
                tokio::pin!(collect);
                let result = loop {
                    tokio::select! {
                        _=owner.stop.cancelled()=>{
                            owner.state.send_replace(json!({"type":"stopped","fatal":true,"code":"session_closed"}));
                            return;
                        },
                        value=receive.recv()=>if let Some(value)=value {
                            if value["type"]=="ready" {owner.state.send_replace(value);delay=1;}
                            else if value["type"]=="data" {let mut log=owner.log.lock().unwrap();if let Err(error)=log.append(&value["record"]){break Err(failure("output_append",&log.directory,&error,false));}owner.changed.notify_waiters();}
                        },
                        result=&mut collect=>break result,
                    }
                };
                if result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.code == "recovery_storage_unavailable")
                {
                    let error=result.err().unwrap();
                    owner.state.send_replace(json!({"type":"recovering","fatal":true,"code":error.code,"diagnostic_id":error.diagnostic_id}));
                    return;
                }
                // Drain records already accepted from native pumps before recovery.
                while let Ok(value) = receive.try_recv() {
                    if value["type"] == "data" {
                        let mut log=owner.log.lock().unwrap();
                        if let Err(error)=log.append(&value["record"]) {
                            let error=failure("output_drain_append",&log.directory,&error,false);
                            owner.state.send_replace(json!({"type":"recovering","fatal":true,"code":error.code,"diagnostic_id":error.diagnostic_id}));
                            return;
                        }
                        owner.changed.notify_waiters();
                    }
                }
                let error=result.err().unwrap_or_else(||Error::new("output_closed",false));
                let code=error.code;
                let fatal = !crate::watch::recoverable(&code);
                owner
                    .state
                    .send_replace(json!({"type":"recovering","code":code,"fatal":fatal,"diagnostic_id":error.diagnostic_id}));
                if fatal {
                    return;
                }
                tokio::select! {_=owner.stop.cancelled()=>{
                    owner.state.send_replace(json!({"type":"stopped","fatal":true,"code":"session_closed"}));
                    return;
                },_=tokio::time::sleep(std::time::Duration::from_secs(delay))=>{}}
                delay = (delay * 2).min(15);
            }
        });
        Ok(feed)
    }
    pub fn forget_feed(&self, session: &str, client: &str) {
        let name = key(format!("{client}\0{session}").as_bytes());
        if let Some(feed) = self.feeds.lock().unwrap().get(&name) {
            feed.stop.cancel();
        }
    }
}
pub struct Feed {
    pub log: Mutex<Log>,
    pub changed: Notify,
    pub state: watch::Sender<Value>,
    pub stop: CancellationToken,
}
impl Feed {
    fn open(path: PathBuf) -> Result<Self, Error> {
        Ok(Self {
            log: Mutex::new(Log::open(path.clone()).map_err(|error| failure("output_log_open",&path,&error,false))?),
            changed: Notify::new(),
            state: watch::channel(json!({"type":"recovering"})).0,
            stop: CancellationToken::new(),
        })
    }
}

/// Segmented JSON records; byte cursors survive Gateway restarts. Fully consumed
/// old segments are removed, retaining two segments for recent transcript replay.
pub struct Log {
    directory: PathBuf,
    segments: BTreeMap<u64, u64>,
    end: u64,
}
impl Log {
    pub(crate) fn directory(&self)->&Path {&self.directory}
    pub fn open(directory: PathBuf) -> std::io::Result<Self> {
        fs::create_dir_all(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        let mut segments = BTreeMap::new();
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".events"))
            {
                if let Ok(start) = name.parse::<u64>() {
                    segments.insert(start, entry.metadata()?.len());
                }
            }
        }
        if let Some((start, length)) = segments.last_key_value().map(|(a, b)| (*a, *b)) {
            let path = directory.join(format!("{start:020}.events"));
            let mut file = OpenOptions::new().read(true).write(true).open(path)?;
            let mut position = 0;
            while position < length {
                let mut header = [0; 4];
                if file.read_exact(&mut header).is_err() {
                    break;
                }
                let size = u32::from_be_bytes(header) as u64;
                if size > session::NATIVE_LIMIT as u64 {
                    return Err(std::io::Error::other("record bound"));
                }
                if position + 4 + size > length {
                    break;
                }
                file.seek(SeekFrom::Current(size as i64))?;
                position += 4 + size;
            }
            if position != length {
                file.set_len(position)?;
                file.sync_all()?;
                segments.insert(start, position);
            }
        }
        let end = segments
            .last_key_value()
            .map_or(0, |(start, len)| start + len);
        Ok(Self {
            directory,
            segments,
            end,
        })
    }
    fn path(&self, start: u64) -> PathBuf {
        self.directory.join(format!("{start:020}.events"))
    }
    pub fn first(&self) -> u64 {
        self.segments
            .first_key_value()
            .map_or(self.end, |(start, _)| *start)
    }
    pub fn end(&self) -> u64 {
        self.end
    }
    pub fn append(&mut self, value: &Value) -> std::io::Result<u64> {
        let bytes = serde_json::to_vec(value)?;
        let start = match self.segments.last_key_value() {
            Some((start, len)) if *len < 1024 * 1024 => *start,
            _ => self.end,
        };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(self.path(start))?;
        let previous = self.end - start;
        let write = (|| -> std::io::Result<()> {
            file.write_all(&(bytes.len() as u32).to_be_bytes())?;
            file.write_all(&bytes)?;
            file.sync_data()?;
            File::open(&self.directory)?.sync_all()
        })();
        if let Err(error) = write {
            file.set_len(previous)?;
            file.sync_all()?;
            return Err(error);
        }
        self.end += 4 + bytes.len() as u64;
        self.segments.insert(start, self.end - start);
        Ok(self.end)
    }
    pub fn read(&self, cursor: u64) -> std::io::Result<Option<(u64, Value)>> {
        if cursor == self.end {
            return Ok(None);
        }
        if cursor < self.first() || cursor > self.end {
            return Err(std::io::Error::other("output_cursor_expired"));
        }
        let (start, _) = self
            .segments
            .range(..=cursor)
            .next_back()
            .ok_or_else(|| std::io::Error::other("cursor"))?;
        let mut f = File::open(self.path(*start))?;
        f.seek(SeekFrom::Start(cursor - start))?;
        let mut length = [0; 4];
        f.read_exact(&mut length)?;
        let length = u32::from_be_bytes(length) as usize;
        if length > session::NATIVE_LIMIT {
            return Err(std::io::Error::other("record bound"));
        }
        let mut bytes = vec![0; length];
        f.read_exact(&mut bytes)?;
        Ok(Some((
            cursor + 4 + length as u64,
            serde_json::from_slice(&bytes)?,
        )))
    }
    pub fn acknowledge(&mut self, cursor: u64) -> std::io::Result<()> {
        let obsolete: Vec<_> = self
            .segments
            .iter()
            .take(self.segments.len().saturating_sub(2))
            .filter(|(start, len)| *start + *len <= cursor)
            .map(|(start, _)| *start)
            .collect();
        for start in obsolete {
            fs::remove_file(self.path(start))?;
            self.segments.remove(&start);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "recovery_regressions.rs"]
mod regressions;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn journal_reopens_at_the_same_cursor_and_repairs_only_partial_tail() {
        let directory = tempfile::tempdir().unwrap();
        let mut log = Log::open(directory.path().into()).unwrap();
        let first = log.append(&json!({"text":"one"})).unwrap();
        let end = log.append(&json!({"text":"two"})).unwrap();
        let path = log.path(0);
        drop(log);
        OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(&[0, 0])
            .unwrap();
        let log = Log::open(directory.path().into()).unwrap();
        assert_eq!(log.end(), end);
        assert_eq!(
            log.read(first).unwrap().unwrap(),
            (end, json!({"text":"two"}))
        );
        assert!(log.read(end).unwrap().is_none());
    }
    #[tokio::test]
    async fn duplicate_request_joins_native_work_and_survives_receipt_reopen() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("native.sock");
        let mut listener = crate::native_fixture::Listener::bind(&path).unwrap();
        let store = Recovery::open(directory.path().join("state")).unwrap();
        let frame = json!({"id":"same-prompt","request":{"prompt":"one"}});
        let first = tokio::spawn(store.clone().call(path.clone(), frame.clone()));
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        let second = tokio::spawn(store.clone().call(path.clone(), frame.clone()));
        socket
            .get_mut()
            .write_all(b"{\"failure\":null,\"process\":{\"exit_code\":0},\"accepted\":true}\n")
            .await
            .unwrap();
        assert_eq!(
            first.await.unwrap().unwrap(),
            second.await.unwrap().unwrap()
        );
        drop(store);
        let store = Recovery::open(directory.path().join("state")).unwrap();
        assert_eq!(
            store
                .clone()
                .call(path.clone(), frame.clone())
                .await
                .unwrap()["accepted"],
            true
        );
        let mut changed = frame;
        changed["request"]["prompt"] = json!("different");
        assert_eq!(
            store.call(path, changed).await.unwrap_err().code,
            "request_identity_conflict"
        );
    }
    #[test]
    fn consumed_segments_are_reclaimed_but_unread_records_remain() {
        let directory = tempfile::tempdir().unwrap();
        let mut log = Log::open(directory.path().into()).unwrap();
        let record = json!({"data":"x".repeat(1024*1024)});
        let first = log.append(&record).unwrap();
        let second = log.append(&record).unwrap();
        let third = log.append(&record).unwrap();
        log.acknowledge(first).unwrap();
        assert_eq!(log.first(), first);
        assert_eq!(log.read(first).unwrap().unwrap().0, second);
        assert_eq!(log.read(second).unwrap().unwrap().0, third);
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;
    #[tokio::test]
    async fn storage_diagnostics_preserve_errno_and_json_location() {
        let directory=tempfile::tempdir().unwrap();let store=Recovery::open(directory.path().join("state")).unwrap();let path=directory.path().join("native.sock");
        let frame=json!({"id":"receipt-test","secret":"credential-sentinel"});
        let name=key(format!("{}\0receipt-test",path.display()).as_bytes());
        fs::write(store.directory.join(format!("call-{name}.json")),b"{invalid").unwrap();
        let error=store.call(path,frame).await.unwrap_err();assert_eq!(error.code,"recovery_storage_unavailable");assert!(error.forwarded);assert!(error.diagnostic_id.is_some());
        let error=failure("receipt_read",directory.path(),&std::io::Error::from_raw_os_error(13),true);
        assert_eq!(error.code,"recovery_storage_unavailable");assert!(error.forwarded);assert!(error.diagnostic_id.is_some());
    }
    #[tokio::test]
    async fn reconnect_resumes_unacknowledged_records_and_output_collected_offline() {
        let directory = tempfile::tempdir().unwrap();
        let feed = Arc::new(Feed::open(directory.path().into()).unwrap());
        feed.state.send_replace(json!({"type":"ready"}));
        let one = feed.log.lock().unwrap().append(&json!({"n":1})).unwrap();
        feed.log.lock().unwrap().append(&json!({"n":2})).unwrap();
        let (events, mut data) = tokio::sync::mpsc::channel(16);
        let (control, mut replies) = tokio::sync::mpsc::channel(16);
        let (_ack, ack) = watch::channel(0);
        let first = tokio::spawn(crate::session::follow(
            feed.clone(),
            uuid::Uuid::new_v4().to_string().parse().unwrap(),
            0,
            events,
            control,
            ack,
        ));
        assert_eq!(replies.recv().await.unwrap()["type"], "ready");
        assert_eq!(data.recv().await.unwrap()["record"]["n"], 1);
        first.abort();
        let _ = first.await;
        feed.log.lock().unwrap().append(&json!({"n":3})).unwrap();
        let (events, mut data) = tokio::sync::mpsc::channel(16);
        let (control, mut replies) = tokio::sync::mpsc::channel(16);
        let (_ack, ack) = watch::channel(one);
        let resumed = tokio::spawn(crate::session::follow(
            feed.clone(),
            uuid::Uuid::new_v4().to_string().parse().unwrap(),
            one,
            events,
            control,
            ack,
        ));
        replies.recv().await.unwrap();
        assert_eq!(data.recv().await.unwrap()["record"]["n"], 2);
        assert_eq!(data.recv().await.unwrap()["record"]["n"], 3);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), data.recv())
                .await
                .is_err()
        );
        resumed.abort();
    }
}
