//! Filesystem effects. Artifact-relative access uses directory descriptors and
//! O_NOFOLLOW at every component, including metadata. No locks or snapshots.
use crate::{
    error::{Error, Result, check_cancel},
    path::{PathValue, RelativePath},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, Dir, FileType, Mode, OFlags},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

pub use crate::contracts::MAX_READ_BYTES;
use crate::contracts::{MAX_METADATA_BYTES, MAX_DEPTH};
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// Allocated/normalized ID; storage never reparses request identifiers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ArtifactId(String);

pub struct Store {
    root: PathBuf,
    fd: OwnedFd,
}
#[derive(Debug, Serialize)]
pub struct Allocation {
    pub artifact_id: ArtifactId,
    pub directory: PathBuf,
}
pub struct Artifact {
    metadata: OwnedFd,
    content: OwnedFd,
}

impl Store {
    pub fn open(root: &Path, create: bool) -> Result<Self> {
        if create {
            std::fs::create_dir_all(root)?;
        }
        let root = std::fs::canonicalize(root)?;
        let fd = fs::open(&root, DIR_FLAGS, Mode::empty())?;
        Ok(Self { root, fd })
    }
    pub fn allocate(&self, cancel: &AtomicBool) -> Result<Allocation> {
        loop {
            check_cancel(cancel)?;
            let id = Uuid::new_v4().to_string();
            match fs::mkdirat(&self.fd, id.as_str(), Mode::from_raw_mode(0o700)) {
                Err(rustix::io::Errno::EXIST) => continue,
                Err(e) => return Err(e.into()),
                Ok(()) => {}
            }
            // On an initialization failure remove only our empty directories.
            let initialize = || -> Result<()> {
                check_cancel(cancel)?;
                let fd = fs::openat(&self.fd, id.as_str(), DIR_FLAGS, Mode::empty())?;
                fs::mkdirat(&fd, "content", Mode::from_raw_mode(0o700))?;
                Ok(())
            };
            if let Err(e) = initialize() {
                let cleanup = fs::unlinkat(&self.fd, id.as_str(), AtFlags::REMOVEDIR);
                let mut error = e.with_effects(serde_json::json!({"artifact_id":id,
                    "allocation_initialized":false, "allocation_removed":cleanup.is_ok()}));
                if let Err(cleanup) = cleanup {
                    error.uncertain = true;
                    error.effects.as_mut().unwrap()["cleanup_error"] = serde_json::json!({
                        "code":"cleanup_failed", "message":format!("allocation cleanup failed: {cleanup}")});
                }
                return Err(error);
            }
            return Ok(Allocation {
                directory: self.root.join(&id).join("content"),
                artifact_id: ArtifactId(id),
            });
        }
    }
    pub fn artifact(&self, id: &ArtifactId) -> Result<Artifact> {
        let metadata = fs::openat(&self.fd, id.0.as_str(), DIR_FLAGS, Mode::empty())?;
        let content = fs::openat(&metadata, "content", DIR_FLAGS, Mode::empty())?;
        Ok(Artifact { metadata, content })
    }
}

pub use mrc_discovery_protocol::interfaces::artifact::NodeKind;
#[derive(Debug, Serialize)]
pub struct Node {
    pub path: RelativePath,
    pub kind: NodeKind,
    pub size_bytes: u64,
}
#[derive(Debug, Serialize)]
pub struct Issue {
    pub code: &'static str,
    pub path: Option<PathValue>,
    pub message: String,
}
#[derive(Debug)]
pub struct Scan {
    pub nodes: Vec<Node>,
    pub issues: Vec<Issue>,
}

impl Artifact {
    /// Ingestion never follows content symlinks or overwrites a published file.
    /// An interrupted transfer remains at a reserved partial name, not the target.
    pub fn append(&self,path:&RelativePath,offset:u64,bytes:&[u8],eof:bool,cancel:&AtomicBool)->Result<()> {
        check_cancel(cancel)?;
        let mut parts=path.as_bytes().split(|b|*b==b'/').collect::<Vec<_>>();
        if parts.iter().any(|p|p.ends_with(b".mrc-partial")){return Err(Error::invalid("reserved ingestion path"));}
        let name=parts.pop().expect("validated path");
        let mut parent=fs::openat(&self.content,".",DIR_FLAGS,Mode::empty())?;
        for part in parts {
            match fs::mkdirat(&parent,OsStr::from_bytes(part),Mode::from_raw_mode(0o700)) {
                Ok(())=>{fs::fsync(&parent)?;},
                Err(rustix::io::Errno::EXIST)=>{},
                Err(e)=>return Err(e.into()),
            }
            parent=fs::openat(&parent,OsStr::from_bytes(part),DIR_FLAGS,Mode::empty())?;
        }
        match fs::statat(&parent,OsStr::from_bytes(name),AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT)=>{},
            _=>return Err(Error::invalid("ingestion target already exists or cannot be inspected")),
        }
        let partial=[name,b".mrc-partial"].concat();
        let flags=OFlags::WRONLY|OFlags::NOFOLLOW|OFlags::CLOEXEC|OFlags::NONBLOCK
            |if offset==0 {OFlags::CREATE|OFlags::EXCL}else{OFlags::empty()};
        let fd=fs::openat(&parent,OsStr::from_bytes(&partial),flags,Mode::from_raw_mode(0o600))?;
        let stat=fs::fstat(&fd)?;
        if FileType::from_raw_mode(stat.st_mode)!=FileType::RegularFile || stat.st_nlink!=1 || stat.st_size<0 || stat.st_size as u64!=offset {
            return Err(Error::invalid("ingestion offset or file type mismatch"));
        }
        // Once writes begin, errors describe possible partial effects; never auto retry.
        let write=||->Result<()> {
            let mut file=File::from(fd);
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(bytes)?;
            file.sync_all()?;
            if eof {
                // NOREPLACE also protects against a target introduced during writes.
                fs::renameat_with(&parent,OsStr::from_bytes(&partial),&parent,OsStr::from_bytes(name),fs::RenameFlags::NOREPLACE)?;
            }
            fs::fsync(&parent)?;
            Ok(())
        };
        write().map_err(|mut e| {e.uncertain=true;e.with_effects(serde_json::json!({"ingestion_attempted":true}))})
    }

    fn parent(&self, path: &RelativePath) -> Result<(OwnedFd, Vec<u8>)> {
        let mut parts = path.as_bytes().split(|b| *b == b'/').collect::<Vec<_>>();
        let name = parts.pop().expect("validated nonempty path").to_vec();
        let mut fd = fs::openat(&self.content, ".", DIR_FLAGS, Mode::empty())?;
        for part in parts {
            fd = fs::openat(&fd, OsStr::from_bytes(part), DIR_FLAGS, Mode::empty())?;
        }
        Ok((fd, name))
    }
    pub fn read(&self, path: &RelativePath, offset: u64, max_bytes: usize, cancel: &AtomicBool) -> Result<ReadResult> {
        check_cancel(cancel)?;
        let (parent, name) = self.parent(path)?;
        let stat = fs::statat(&parent, OsStr::from_bytes(&name), AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(Error::invalid(
                "retrieval requires a regular file; links and special files are not followed",
            ));
        }
        let fd = fs::openat(&parent, OsStr::from_bytes(&name), FILE_FLAGS, Mode::empty())?;
        let mut file = File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(Error::invalid(
                "retrieval requires a regular file; links and special files are not followed",
            ));
        }
        file.seek(SeekFrom::Start(offset))?;
        Ok(read_bounded(&mut file, offset, max_bytes, cancel))
    }
    pub fn scan(&self, cancel: &AtomicBool) -> Result<Scan> {
        self.scan_with_budget(cancel, &mut crate::resources::Budget::new())
    }
    pub(crate) fn scan_with_budget(&self, cancel: &AtomicBool, budget: &mut crate::resources::Budget) -> Result<Scan> {
        let mut scan = Scan {
            nodes: Vec::new(),
            issues: Vec::new(),
        };
        self.walk(&self.content, &[], 0, &mut scan, cancel, budget)
            .map_err(|e| e.with_effects(serde_json::json!({"entries_observed":scan.nodes.len()})))?;
        Ok(scan)
    }
    fn walk(&self, fd: &OwnedFd, prefix: &[u8], depth: usize, scan: &mut Scan, cancel: &AtomicBool, budget: &mut crate::resources::Budget) -> Result<()> {
        let issue = |scan: &mut Scan, budget: &mut crate::resources::Budget, path: &[u8], code, message: String| -> Result<()> {
            budget.charge(256 + path.len() * 2 + message.len())?;
            scan.issues.push(Issue {
                code,
                path: (!path.is_empty()).then(|| PathValue::from_bytes(path)),
                message,
            });
            Ok(())
        };
        if cancel.load(Ordering::Relaxed) {
            issue(scan, budget, prefix, "cancelled", "scan cancelled".into())?; return Ok(());
        }
        if depth > MAX_DEPTH {
            issue(scan, budget, prefix, "depth_limit", "directory depth limit (256) reached".into())?;
            return Ok(());
        }
        let mut dir = match Dir::read_from(fd) {
            Ok(dir) => dir,
            Err(e) => {
                issue(scan, budget, prefix, "io_error", e.to_string())?;
                return Ok(());
            }
        };
        let mut names = Vec::new();
        for entry in &mut dir {
            if cancel.load(Ordering::Relaxed) {
                issue(scan, budget, prefix, "cancelled", "scan cancelled".into())?; return Ok(());
            }
            match entry {
                Ok(entry) => {
                    let name = entry.file_name().to_bytes();
                    if name != b"." && name != b".." {
                        budget.charge(256 + name.len() + prefix.len())?;
                        names.push(name.to_vec());
                    }
                }
                Err(e) => {
                    issue(scan, budget, prefix, "io_error", e.to_string())?;
                    break;
                }
            }
        }
        names.sort();
        for name in names {
            if cancel.load(Ordering::Relaxed) {
                issue(scan, budget, prefix, "cancelled", "scan cancelled".into())?; return Ok(());
            }
            let mut path = prefix.to_vec();
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend(&name);
            match self.observe(fd, &name, &path, depth, scan, cancel, budget) {
                Ok(()) => {}
                Err(e) if e.code == "metadata_limit" => return Err(e),
                Err(e) => issue(scan, budget, &path, "io_error", e.to_string())?,
            }
        }
        Ok(())
    }
    fn observe(
        &self,
        fd: &OwnedFd,
        name: &[u8],
        path: &[u8],
        depth: usize,
        scan: &mut Scan,
        cancel: &AtomicBool,
        budget: &mut crate::resources::Budget,
    ) -> Result<()> {
        let path = RelativePath::from_bytes(path.to_vec())?;
        let stat = fs::statat(fd, OsStr::from_bytes(name), AtFlags::SYMLINK_NOFOLLOW)?;
        let kind = match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => NodeKind::Directory,
            FileType::RegularFile => NodeKind::File,
            FileType::Symlink => NodeKind::Symlink,
            _ => NodeKind::Special,
        };
        let is_dir = matches!(kind, NodeKind::Directory);
        budget.charge(256 + path.as_bytes().len() * 2)?;
        scan.nodes.push(Node {
            path: path.clone(),
            kind,
            size_bytes: stat.st_size.max(0) as u64,
        });
        if is_dir {
            let child = fs::openat(fd, OsStr::from_bytes(name), DIR_FLAGS, Mode::empty())?;
            self.walk(&child, path.as_bytes(), depth + 1, scan, cancel, budget)?;
        }
        Ok(())
    }
    /// Atomically replaces artifact-owned metadata, not content. No snapshot or lock.
    pub fn save_index<T: Serialize>(&self, index: &T, cancel: &AtomicBool) -> Result<()> {
        self.save_metadata("index.json", index, cancel)
    }
    fn save_metadata<T: Serialize>(&self, name: &str, value: &T, cancel: &AtomicBool) -> Result<()> {
        check_cancel(cancel)?;
        let bytes = crate::resources::serialize_bounded(value, MAX_METADATA_BYTES)?;
        let temp = format!(".tmp-{}", Uuid::new_v4());
        let fd = fs::openat(
            &self.metadata,
            temp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?;
        let mut published = false;
        let result = (|| -> Result<()> {
            let mut file = File::from(fd);
            check_cancel(cancel)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            check_cancel(cancel)?;
            fs::renameat(&self.metadata, temp.as_str(), &self.metadata, name)?;
            published = true;
            // Once published, complete required durability work despite a signal.
            fs::fsync(&self.metadata)?;
            Ok(())
        })();
        settle_metadata(result, published, name, ||
            fs::unlinkat(&self.metadata, temp.as_str(), AtFlags::empty()).map_err(Error::from))
    }

    pub fn symlinks(&self, cancel: &AtomicBool) -> Result<SymlinkRecords<'_>> {
        let document = match fs::openat(&self.metadata, "symlinks.json", FILE_FLAGS, Mode::empty())
        {
            Err(rustix::io::Errno::NOENT) => SymlinkIndex {
                version: 1,
                links: Vec::new(),
            },
            Err(e) => return Err(e.into()),
            Ok(fd) => {
                let mut file = File::from(fd);
                if !file.metadata()?.is_file() {
                    return Err(Error::new("metadata_invalid", "symlinks.json is not a regular file"));
                }
                let read = read_bounded(&mut file, 0, MAX_METADATA_BYTES, cancel);
                if let Some(e) = read.error {
                    return Err(Error::new(if read.cancelled { "cancelled" } else { "io_error" }, e));
                }
                if read.truncated {
                    return Err(Error::new("metadata_limit", "symlinks.json exceeds 32 MiB"));
                }
                let mut doc: SymlinkIndex = serde_json::from_slice(&read.bytes)
                    .map_err(|_| Error::new("metadata_invalid", "invalid symlink metadata"))?;
                if doc.version != 1 {
                    return Err(Error::new("metadata_invalid", "unsupported symlink index version"));
                }
                let mut paths = HashSet::new();
                for link in &mut doc.links {
                    let path = link.path.relative().map_err(|_| Error::new("metadata_invalid", "invalid stored path"))?;
                    if !paths.insert(path.clone()) {
                        return Err(Error::new("metadata_invalid", "duplicate stored symlink path"));
                    }
                    link.path = PathValue::from_bytes(&path);
                    let target = link.target.bytes().map_err(|_| Error::new("metadata_invalid", "invalid stored target"))?;
                    if target.is_empty() || target.contains(&0) {
                        return Err(Error::new("metadata_invalid", "invalid stored symlink target"));
                    }
                }
                doc
            }
        };
        Ok(SymlinkRecords {
            artifact: self,
            document,
        })
    }
}

/// The raw bytes are retained internally for preview generation and encoded by
/// the protocol edge. EOF is unknown if a read failed after returning bytes.
#[derive(Debug)]
pub struct ReadResult {
    pub bytes: Vec<u8>,
    pub offset: u64,
    pub eof: Option<bool>,
    pub truncated: bool,
    pub error: Option<String>,
    pub cancelled: bool,
}
impl ReadResult {
    pub fn base64(&self) -> String {
        STANDARD.encode(&self.bytes)
    }
}
pub fn read_bounded(reader: &mut impl Read, offset: u64, limit: usize, cancel: &AtomicBool) -> ReadResult {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut error = None;
    let mut eof = Some(false);
    let mut cancelled = false;
    while bytes.len() <= limit {
        if cancel.load(Ordering::Relaxed) {
            error = Some("read cancelled".into()); eof = None; cancelled = true; break;
        }
        let want = buffer.len().min(limit + 1 - bytes.len());
        match reader.read(&mut buffer[..want]) {
            Ok(0) => {
                eof = Some(true);
                break;
            }
            Ok(n) => bytes.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                error = Some(e.to_string());
                eof = None;
                break;
            }
        }
    }
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    ReadResult {
        bytes,
        offset,
        eof,
        truncated,
        error,
        cancelled,
    }
}

pub use mrc_discovery_protocol::interfaces::artifact::{SymlinkRecord,SymlinkIndex};
pub struct SymlinkRecords<'a> {
    artifact: &'a Artifact,
    document: SymlinkIndex,
}
impl SymlinkRecords<'_> {
    pub fn document(&self) -> &SymlinkIndex {
        &self.document
    }
    /// Observe the link itself, never its target. Keep historical detached records
    /// unless a current link at the same path supplies a new observation.
    pub fn observe(&mut self, path: &RelativePath, cancel: &AtomicBool) -> Result<&SymlinkRecord> {
        check_cancel(cancel)?;
        let (parent, name) = self.artifact.parent(path)?;
        let target = fs::readlinkat(&parent, OsStr::from_bytes(&name), Vec::new())?;
        let path = PathValue::from_bytes(path.as_bytes());
        let record = SymlinkRecord {
            path: path.clone(),
            target: PathValue::from_bytes(target.to_bytes()),
            removal_confirmed: false,
        };
        let position = if let Some(position) = self.document.links.iter().position(|l| l.path == path) {
            self.document.links[position] = record;
            position
        } else {
            self.document.links.push(record);
            self.document.links.len() - 1
        };
        Ok(&self.document.links[position])
    }
    pub fn save(&self, cancel: &AtomicBool) -> Result<()> {
        self.artifact.save_metadata("symlinks.json", &self.document, cancel)
    }
}

// Decides settlement at the filesystem owner, including post-rename durability
// failures. Never unlink a name after publication or hide required cleanup errors.
fn settle_metadata(
    result: Result<()>, published: bool, name: &str,
    cleanup: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let Err(mut error) = result else { return Ok(()); };
    let mut effects = serde_json::json!({"metadata_name":name, "metadata_published":published,
        "metadata_durable":false});
    if published {
        error.uncertain = true;
    } else {
        let cleanup = cleanup();
        effects["temporary_removed"] = serde_json::json!(cleanup.is_ok());
        if let Err(cleanup) = cleanup {
            error.uncertain = true;
            effects["cleanup_error"] = serde_json::json!({"code":"cleanup_failed",
                "message":format!("temporary metadata cleanup failed: {cleanup}")});
        }
    }
    error.effects = Some(effects); Err(error)
}

#[cfg(test)]
mod settlement_tests {
    use super::*;

    #[test]
    fn wide_scan_stops_at_budget_before_publication() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let store = Store::open(temp.path(), false).unwrap();
        let a = store.allocate(&cancel).unwrap();
        for name in ["a", "b", "c"] { std::fs::write(a.directory.join(name), b"").unwrap(); }
        let artifact = store.artifact(&a.artifact_id).unwrap();
        let mut budget = crate::resources::Budget::with_limit(512);
        assert_eq!(artifact.scan_with_budget(&cancel, &mut budget).unwrap_err().code, "metadata_limit");
        assert!(!a.directory.parent().unwrap().join("index.json").exists());
    }

    #[test]
    fn oversized_serialization_preserves_existing_metadata_without_temporary_files() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let store = Store::open(temp.path(), false).unwrap();
        let a = store.allocate(&cancel).unwrap();
        let artifact = store.artifact(&a.artifact_id).unwrap();
        artifact.save_index(&serde_json::json!({"old":true}), &cancel).unwrap();
        let metadata = a.directory.parent().unwrap().join("index.json");
        let previous = std::fs::read(&metadata).unwrap();
        assert_eq!(artifact.save_index(&"x".repeat(MAX_METADATA_BYTES), &cancel).unwrap_err().code, "metadata_limit");
        assert_eq!(std::fs::read(metadata).unwrap(), previous);
        assert!(std::fs::read_dir(a.directory.parent().unwrap()).unwrap().all(|e|
            !e.unwrap().file_name().to_string_lossy().starts_with(".tmp-")));
    }

    #[test]
    fn failed_unpublished_metadata_reports_confirmed_cleanup() {
        let result = settle_metadata(Err(Error::new("cancelled", "cancelled")), false,
            "index.json", || Ok(()));
        let error = result.unwrap_err();
        assert!(!error.uncertain);
        assert_eq!(error.code, "cancelled");
        let effects = error.effects.unwrap();
        assert_eq!(effects["metadata_published"], false);
        assert_eq!(effects["temporary_removed"], true);
    }

    #[test]
    fn required_cleanup_failure_overrides_cancelled_settlement() {
        let error = settle_metadata(Err(Error::new("cancelled", "cancelled")), false,
            "index.json", || Err(Error::new("io_error", "unlink failed"))).unwrap_err();
        let response = crate::protocol::Outcome::error(error);
        assert_eq!(response.status, crate::protocol::Status::Failed);
        assert!(response.settlement.is_some());
        let effects = response.result.unwrap();
        assert_eq!(effects["temporary_removed"], false);
        assert_eq!(effects["cleanup_error"]["code"], "cleanup_failed");
    }

    #[test]
    fn post_publication_sync_failure_is_uncertain_and_never_unlinks() {
        let error = settle_metadata(Err(Error::new("io_error", "sync failed")), true,
            "index.json", || panic!("published metadata must not be unlinked")).unwrap_err();
        assert!(error.uncertain);
        let response = crate::protocol::Outcome::error(error);
        assert_eq!(response.status, crate::protocol::Status::Failed);
        assert!(response.settlement.is_some());
        assert_eq!(response.result.unwrap()["metadata_published"], true);
    }

    #[test]
    fn settled_publication_does_not_run_cleanup_or_become_cancelled() {
        settle_metadata(Ok(()), true, "index.json", || panic!("settled work needs no cleanup"))
            .unwrap();
    }
}
