//! CLI navigation state only. Never a transcript, a run owner, or a Goal default.
use serde::{Deserialize, Serialize};
use std::{fs, io::{self, Read, Write}, os::unix::fs::{DirBuilderExt, OpenOptionsExt}, path::{Path, PathBuf}};
use protocol::TraceId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LastGoal {
    pub goal_id: String,
    /// A reference to an observed run whose terminal answer was not yet seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_activity: Option<TraceId>,
}
impl LastGoal {
    fn validate(&self) -> io::Result<()> {
        protocol::interfaces::goal::Selector::Id { id: self.goal_id.clone() }.validate()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }
}
/// Existing entries get independent CLI state without rewriting user configuration.
pub fn path(entry: &mrc_entry_config::Entry, entry_path: &Path) -> io::Result<PathBuf> {
    if entry.resources.get("cli").and_then(|v| v.get("last_goal_path")).is_some() {
        return entry.resource_path("cli.last_goal_path");
    }
    use sha2::{Digest, Sha256};
    let identity = fs::canonicalize(entry_path)?;
    let key = Sha256::digest(identity.as_os_str().as_encoded_bytes());
    Ok(mrc_entry_config::xdg("XDG_STATE_HOME", ".local/state")?
        .join("mrc-cli/environments").join(format!("{key:x}")).join("last-goal.json"))
}
pub fn read(path: &Path) -> io::Result<Option<LastGoal>> {
    let file = match fs::OpenOptions::new().read(true).custom_flags(nix::libc::O_NOFOLLOW).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new(); file.take(4097).read_to_end(&mut bytes)?;
    if bytes.len() > 4096 { return Err(io::Error::new(io::ErrorKind::InvalidData, "last goal exceeds 4 KiB")); }
    let record: LastGoal = serde_json::from_slice(&bytes)?;
    record.validate()?;
    Ok(Some(record))
}
pub fn write(path: &Path, record: &LastGoal) -> io::Result<()> {
    record.validate()?;
    let parent = path.parent().ok_or_else(|| io::Error::other("last goal has no parent"))?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err(io::Error::other("last goal path is not a regular file")),
        Ok(_) => {},
        Err(e) if e.kind() == io::ErrorKind::NotFound => {},
        Err(e) => return Err(e),
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut file, record)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    fs::File::open(parent)?.sync_all()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn implicit_navigation_is_per_entry_and_accepts_explicit_paths() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = mrc_entry_config::Entry::at_roots(dir.path().join("config"),
            dir.path().join("state"), dir.path().join("data"), false).unwrap();
        assert_eq!(path(&entry, dir.path()).unwrap(), dir.path().join("state/last-goal.json"));
        entry.resources.get_mut("cli").unwrap().as_object_mut().unwrap().remove("last_goal_path");
        let a = dir.path().join("one.yaml");
        let b = dir.path().join("two.yaml");
        fs::write(&a, "").unwrap();
        fs::write(&b, "").unwrap();
        let alias = dir.path().join("alias.yaml");
        std::os::unix::fs::symlink(&a, &alias).unwrap();
        assert_eq!(path(&entry, &a).unwrap(), path(&entry, &alias).unwrap());
        assert_ne!(path(&entry, &a).unwrap(), path(&entry, &b).unwrap());
    }

    #[test]
    fn separate_environment_selection_and_atomic_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a/last-goal.json"); let b = dir.path().join("b/last-goal.json");
        assert_eq!(read(&a).unwrap(), None);
        let first = LastGoal { goal_id: "a".into(), pending_activity: None };
        write(&a, &first).unwrap();
        assert_eq!(read(&a).unwrap(), Some(first)); assert_eq!(read(&b).unwrap(), None);
        let next = LastGoal { goal_id: "other".into(), pending_activity: Some(crate::client::trace()) };
        write(&a, &next).unwrap(); assert_eq!(read(&a).unwrap(), Some(next));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&a, "bad").unwrap(); assert!(read(&a).is_err());
    }
}
