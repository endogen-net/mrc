use crate::{
    AuthError, Result,
    protocol::{Account, PendingLogin},
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
    sync::{Arc, atomic::{AtomicBool, Ordering}},
};
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_STORE: u64 = 1024 * 1024;
#[derive(Clone)]
pub(crate) struct Store {
    directory: PathBuf,
    cancelled: Arc<AtomicBool>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u32,
    host_id: String,
    accounts: Vec<Account>,
    #[serde(default)]
    default_account: Option<String>,
    #[serde(default)]
    account_data_default: Option<String>,
}
pub(crate) struct Locked {
    directory: PathBuf,
    _lock: File,
    state: State,
}
impl Store {
    pub(crate) fn new(directory: crate::input::Directory) -> Result<Self> {
        let directory = directory.into_path();
        // Follow directory aliases, then retain the resolved path so later alias
        // changes do not redirect this store. Credential and lock files still
        // use O_NOFOLLOW and their existing ownership/permission checks.
        let mut current = PathBuf::new();
        for part in directory.components() {
            current.push(part);
            let metadata = if crate::definitions::DIRECTORY_PROTECTION.reject_symlink_ancestors {
                fs::symlink_metadata(&current)
            } else {
                fs::metadata(&current)
            };
            match metadata {
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Err(AuthError::Storage),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    DirBuilder::new()
                        .mode(crate::definitions::DIRECTORY_PROTECTION.create_mode)
                        .create(&current)
                        .map_err(|error| AuthError::Storage.io(&error,"create_directory",Some(&current)))?;
                }
                Err(error) => return Err(AuthError::Storage.io(&error,"inspect_ancestor",Some(&current))),
            }
        }
        let directory = fs::canonicalize(&directory)
            .map_err(|error| AuthError::Storage.io(&error,"resolve_directory",Some(&directory)))?;
        let m = fs::metadata(&directory).map_err(|error| AuthError::Storage.io(&error,"inspect_directory",Some(&directory)))?;
        if (crate::definitions::DIRECTORY_PROTECTION.require_effective_owner
            && m.uid() != unsafe { libc::geteuid() })
            || m.mode() & crate::definitions::DIRECTORY_PROTECTION.forbidden_permission_bits != 0
        {
            return Err(AuthError::Storage);
        }
        Ok(Self { directory, cancelled: Arc::new(AtomicBool::new(false)) })
    }
    pub(crate) fn request_cancel(&self) { self.cancelled.store(true, Ordering::Release); }
    pub(crate) async fn cancelled(&self) {
        while !self.cancelled.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    pub(crate) async fn lock(&self) -> Result<Locked> {
        let directory = self.directory.clone();
        let cancelled = self.cancelled.clone();
        tokio::task::spawn_blocking(move || {
            if cancelled.load(Ordering::Acquire) { return Err(AuthError::Cancelled); }
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
                .open(directory.join("store.lock"))
                .map_err(|error| AuthError::Storage.io(&error,"open_lock",Some(&directory.join("store.lock"))))?;
            secure_file(&lock)?;
            let start = Instant::now();
            loop {
                if cancelled.load(Ordering::Acquire) { return Err(AuthError::Cancelled); }
                match lock.try_lock_exclusive() {
                    Ok(()) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if start.elapsed() > Duration::from_secs(75) {
                            return Err(AuthError::Busy);
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(error) => return Err(AuthError::Storage.io(&error,"lock_exclusive",Some(&directory.join("store.lock")))),
                }
            }
            let state = read_state(&directory)?.unwrap_or_else(|| State {
                version: 1,
                host_id: String::new(),
                accounts: vec![],
                default_account: None,
                account_data_default: None,
            });
            if state.version != 1
                || (!state.host_id.is_empty() && state.host_id.strip_prefix("urn:uuid:")
                    .and_then(|s| Uuid::parse_str(s).ok()).is_none())
                || state.accounts.iter().any(|a| !a.valid_record()) {
                return Err(AuthError::Storage);
            }
            let mut ids = std::collections::HashSet::new();
            let mut clients = std::collections::HashSet::new();
            if state
                .accounts
                .iter()
                .any(|a| !ids.insert(&a.id) || (a.method == crate::LoginMethod::Dynamic && !clients.insert(&a.client_id)))
            {
                return Err(AuthError::Storage);
            }
            if state.default_account.as_ref().is_some_and(|id| !state.accounts.iter().any(|a| &a.id == id)) { return Err(AuthError::Storage); }
            if state.account_data_default.as_ref().is_some_and(|id| !state.accounts.iter().any(|a| &a.id == id)) { return Err(AuthError::Storage); }
            Ok(Locked {
                directory,
                _lock: lock,
                state,
            })
        })
        .await
        .map_err(|error| AuthError::Storage.safe_native(&error,"join_lock_owner"))?
    }
}
fn secure_file(file: &File) -> Result<()> {
    let m = file.metadata().map_err(|error| AuthError::Storage.io(&error,"file_metadata",None))?;
    if !m.is_file()
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o077 != 0
        || m.nlink() != 1
    {
        return Err(AuthError::Storage);
    }
    Ok(())
}
fn read_state(directory: &Path) -> Result<Option<State>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(directory.join("credentials.json"));
    let mut file = match file {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(AuthError::Storage.io(&error,"open_credentials",Some(&directory.join("credentials.json")))),
    };
    secure_file(&file)?;
    if file.metadata().map_err(|error| AuthError::Storage.io(&error,"file_metadata",None))?.len() > MAX_STORE {
        return Err(AuthError::Storage);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.read_to_end(&mut bytes)
        .map_err(|error| AuthError::Storage.io(&error,"read_credentials",Some(&directory.join("credentials.json"))))?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| AuthError::Storage.json_error(&error,"decode_credentials"))
}
impl Locked {
    fn save(&self) -> Result<()> {
        self.save_with_sync(|directory| File::open(directory).and_then(|file| file.sync_all()))
    }
    fn save_with_sync(&self, sync: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<()> {
        let bytes =
            Zeroizing::new(serde_json::to_vec(&self.state).map_err(|error| AuthError::Storage.json_error(&error,"encode_credentials"))?);
        if bytes.len() as u64 > MAX_STORE {
            return Err(AuthError::Storage);
        }
        let mut temporary =
            tempfile::NamedTempFile::new_in(&self.directory).map_err(|error| AuthError::Storage.io(&error,"create_credential_staging",Some(&self.directory)))?;
        secure_file(temporary.as_file())?;
        temporary
            .write_all(&bytes)
            .map_err(|error| AuthError::Storage.io(&error,"write_credential_staging",Some(&self.directory)))?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|error| AuthError::Storage.io(&error,"sync_credential_staging",Some(&self.directory)))?;
        temporary
            .persist(self.directory.join("credentials.json"))
            .map_err(|error| AuthError::Storage.io(&error.error,"publish_credentials",Some(&self.directory.join("credentials.json"))))?;
        sync(&self.directory).map_err(|error| AuthError::PersistenceUncertain.io(&error,"sync_credential_directory",Some(&self.directory)))
    }
    pub(crate) fn host_id(&mut self) -> Result<String> {
        if self.state.host_id.is_empty() {
            self.state.host_id = format!("urn:uuid:{}", Uuid::new_v4());
            self.save()?;
        }
        Ok(self.state.host_id.clone())
    }
    pub(crate) fn default_account(&self) -> Option<String> { self.state.default_account.clone() }
    pub(crate) fn set_default_account(&mut self, id: Option<String>) -> Result<()> {
        if let Some(id) = &id { self.account(id)?; }
        self.state.default_account = id;
        self.save()
    }
    pub(crate) fn account_data_default(&self) -> Option<String> { self.state.account_data_default.clone() }
    pub(crate) fn set_account_data_default(&mut self, id: Option<String>) -> Result<()> {
        if let Some(id) = &id { self.account(id)?; }
        self.state.account_data_default = id;
        self.save()
    }
    pub(crate) fn accounts(&self) -> &[Account] {
        &self.state.accounts
    }
    pub(crate) fn account(&self, id: &str) -> Result<&Account> {
        self.state
            .accounts
            .iter()
            .find(|a| a.id == id)
            .ok_or(AuthError::AccountMissing)
    }
    pub(crate) fn replace(&mut self, account: Account) -> Result<()> {
        let index = self
            .state
            .accounts
            .iter()
            .position(|a| a.id == account.id)
            .ok_or(AuthError::AccountMissing)?;
        self.state.accounts[index] = account;
        self.save()
    }
    pub(crate) fn install(
        &mut self,
        pending: &PendingLogin,
        mut account: Account,
    ) -> Result<Account> {
        if self.state.host_id != pending.host_id {
            return Err(AuthError::Conflict);
        }
        if let Some(expected) = &pending.account {
            let current = self.account(&expected.id)?;
            if current.revision != expected.revision
                || current.method != account.method
                || current.client_id != account.client_id
                || current.subject != account.subject
            {
                return Err(AuthError::Conflict);
            }
            account.id = expected.id.clone();
            account.name = current.name.clone();
            account.revision = current.revision.checked_add(1).ok_or(AuthError::Storage)?;
            self.replace(account.clone())?;
        } else {
            if self
                .state
                .accounts
                .iter()
                .any(|a| account.method == crate::LoginMethod::Dynamic && a.client_id == account.client_id)
            {
                return Err(AuthError::Conflict);
            }
            self.state.accounts.push(account.clone());
            self.save()?;
        }
        Ok(account)
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    #[tokio::test]
    async fn publication_and_prepublication_failure_are_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(crate::input::directory(Some(temp.path().to_owned())).unwrap()).unwrap();
        let locked = store.lock().await.unwrap();
        assert_eq!(locked.save_with_sync(|_| Err(std::io::Error::other("synthetic sync failure"))).map_err(|error|error.category().clone()),
            Err(AuthError::PersistenceUncertain));
        assert!(temp.path().join("credentials.json").is_file());
        std::fs::remove_file(temp.path().join("credentials.json")).unwrap();
        std::fs::create_dir(temp.path().join("credentials.json")).unwrap();
        assert_eq!(locked.save().map_err(|error|error.category().clone()), Err(AuthError::Storage));
        assert!(temp.path().join("credentials.json").is_dir());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 2);
    }
}
