use crate::picker::History;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
struct Document {
    // Keep the original ungrouped history readable without migration.
    #[serde(flatten)]
    legacy: History,
    #[serde(default)]
    groups: BTreeMap<String, History>,
}

pub struct Store {
    path: PathBuf,
    _lock: File,
    document: Document,
    group: Option<String>,
}
impl Store {
    pub fn open(path: PathBuf, group: Option<String>) -> io::Result<(Self, History)> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let mut lock_path = path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(lock_path)?;
        lock.try_lock_exclusive().map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("history is locked by another picker: {e}"),
            )
        })?;
        let document: Document = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Document::default(),
            Err(e) => return Err(e),
        };
        for history in std::iter::once(&document.legacy).chain(document.groups.values()) {
            history
                .validate()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        let history = match &group {
            Some(id) => document.groups.get(id).cloned().unwrap_or_default(),
            None => document.legacy.clone(),
        };
        Ok((
            Self {
                path,
                _lock: lock,
                document,
                group,
            },
            history,
        ))
    }
    pub fn save(&mut self, history: &History) -> io::Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        match &self.group {
            Some(id) => {
                self.document.groups.insert(id.clone(), history.clone());
            }
            None => self.document.legacy = history.clone(),
        }
        serde_json::to_writer_pretty(&mut tmp, &self.document)?;
        tmp.write_all(b"\n")?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path).map_err(|e| e.error)?;
        File::open(parent)?.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let (mut store, h) = Store::open(path.clone(), None).unwrap();
        assert!(Store::open(path.clone(), None).is_err());
        store.save(&h).unwrap();
        drop(store);
        assert!(Store::open(path, None).unwrap().1.items.is_empty());
    }
    #[test]
    fn groups_are_isolated_and_preserve_legacy() {
        use crate::picker::Item;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let legacy = History {
            items: vec![Item {
                id: "same-id".into(),
                name: "Legacy".into(),
                selector: "Legacy".into(),
                key: 'l',
                selected_at: Some(1),
            }],
        };
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        for (group, key) in [("goals/project", 'g'), ("other", 'o')] {
            let (mut store, mut history) = Store::open(path.clone(), Some(group.into())).unwrap();
            assert!(history.items.is_empty());
            history.items.push(Item {
                key,
                ..legacy.items[0].clone()
            });
            store.save(&history).unwrap();
        }
        for (group, key) in [
            (Some("goals/project".into()), 'g'),
            (Some("other".into()), 'o'),
            (None, 'l'),
        ] {
            let (_, history) = Store::open(path.clone(), group).unwrap();
            assert_eq!(history.items[0].key, key);
        }
    }

    #[test]
    fn corrupt_history_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        fs::write(&path, b"invalid").unwrap();
        assert!(Store::open(path.clone(), None).is_err());
        assert_eq!(fs::read(path).unwrap(), b"invalid");
    }
}
