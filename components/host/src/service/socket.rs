//! Host-local listener ownership. Never infer ownership from a pathname alone.
use std::{fs, io, os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt}, path::{Path, PathBuf}};
use tokio::net::UnixListener;

pub(super) struct Socket {
    pub listener: UnixListener,
    path: PathBuf,
    identity: Option<(u64, u64)>,
}
impl Socket {
    pub fn bind(path: &Path) -> io::Result<Self> {
        let listener = mrc_invocation::unix_socket::bind(path, |p| UnixListener::bind(p))?;
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.file_type().is_socket() { return Err(io::Error::other("Host socket replaced during bind")); }
        let socket = Self { listener, path: path.into(), identity: Some((metadata.dev(), metadata.ino())) };
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(socket)
    }
    pub fn remove(&mut self) -> io::Result<()> {
        let Some(identity) = self.identity.take() else { return Ok(()); };
        match fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.file_type().is_socket() && (metadata.dev(), metadata.ino()) == identity => fs::remove_file(&self.path),
            Ok(_) => Err(io::Error::other("Host socket replaced; not removed")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}
impl Drop for Socket {
    fn drop(&mut self) {
        // Also covers preparation failure or an abandoned PreparedService.
        if let Err(error) = self.remove() { super::report_io("service_cleanup_failed", &error); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rebinds_after_previous_listener_disappeared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dead.sock");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let _listener = Socket::bind(&path).unwrap();
    }

    #[tokio::test]
    async fn existing_entries_are_never_unlinked_by_host_preparation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.sock");
        for kind in ["file", "symlink", "live"] {
            let listener = match kind {
                "file" => { fs::write(&path, b"preserve").unwrap(); None }
                "symlink" => { std::os::unix::fs::symlink("missing", &path).unwrap(); None }
                _ => Some(std::os::unix::net::UnixListener::bind(&path).unwrap()),
            };
            let before = fs::symlink_metadata(&path).unwrap();
            assert!(super::super::prepare(&path, 1).is_err(), "{kind}");
            let after = fs::symlink_metadata(&path).unwrap();
            assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
            assert!(!path.with_extension("units.json").exists());
            if kind == "file" { assert_eq!(fs::read(&path).unwrap(), b"preserve"); }
            drop(listener); fs::remove_file(&path).unwrap();
        }
    }

    #[tokio::test]
    async fn cleanup_removes_only_the_bound_socket_and_handles_absence() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("host.sock");
        let socket = Socket::bind(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        drop(socket); assert!(!path.exists());
        let mut socket = Socket::bind(&path).unwrap(); fs::remove_file(&path).unwrap();
        socket.remove().unwrap();
    }

    #[tokio::test]
    async fn cleanup_preserves_replacement_files_symlinks_and_sockets() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("host.sock");
        for kind in ["file", "symlink", "socket"] {
            let mut socket = Socket::bind(&path).unwrap();
            let moved = dir.path().join("original.sock"); fs::rename(&path, &moved).unwrap();
            let replacement = match kind {
                "file" => { fs::write(&path, b"preserve").unwrap(); None }
                "symlink" => { std::os::unix::fs::symlink(&moved, &path).unwrap(); None }
                _ => Some(std::os::unix::net::UnixListener::bind(&path).unwrap()),
            };
            let before = fs::symlink_metadata(&path).unwrap();
            assert!(socket.remove().is_err()); drop(socket);
            let after = fs::symlink_metadata(&path).unwrap();
            assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
            drop(replacement); fs::remove_file(&path).unwrap(); fs::remove_file(moved).unwrap();
        }
    }

    #[tokio::test]
    async fn failed_preparation_removes_its_own_socket() {
        let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("host.sock");
        assert!(super::super::prepare_with_queue(&path, 1, Some(dir.path())).is_err());
        assert!(!path.exists());
        // The lock was released too; no manual lock-file deletion is needed.
        assert!(super::super::prepare_with_queue(&path, 1, Some(dir.path())).is_err());
        assert!(!path.exists());
    }
}
