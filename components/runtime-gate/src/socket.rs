//! Gate-local listener ownership, including rollback of partial startup.
use std::{fs, io, os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt}, path::{Path, PathBuf}};
use tokio::net::UnixListener;

pub(crate) struct Socket {
    pub listener: UnixListener,
    path: PathBuf,
    identity: Option<(u64, u64)>,
}
impl Socket {
    pub fn bind(path: &Path) -> io::Result<Self> {
        let listener = mrc_invocation::unix_socket::bind(path, |p| UnixListener::bind(p))?;
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.file_type().is_socket() { return Err(io::Error::other("Gate socket replaced during bind")); }
        let socket = Self { listener, path: path.into(), identity: Some((metadata.dev(), metadata.ino())) };
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(socket)
    }
    pub fn remove(&mut self) -> io::Result<()> {
        let Some(identity) = self.identity.take() else { return Ok(()); };
        match fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.file_type().is_socket() && (metadata.dev(), metadata.ino()) == identity => fs::remove_file(&self.path),
            Ok(_) => Err(io::Error::other("Gate socket replaced; not removed")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}
impl Drop for Socket {
    fn drop(&mut self) {
        if let Err(error) = self.remove() { super::uncorrelated("socket_cleanup_failed", &error); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Gate has no tempfile dependency; use the existing unique test-directory pattern.
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!("mrc-gate-socket-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::DirBuilder::new().mode(0o700).create(&path).unwrap(); Self(path)
        }
    }
    use std::os::unix::fs::DirBuilderExt;
    impl Drop for Directory { fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); } }

    #[tokio::test]
    async fn rebinds_after_previous_listener_disappeared() {
        let dir = Directory::new();
        let path = dir.0.join("dead.sock");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let _listener = Socket::bind(&path).unwrap();
    }

    #[tokio::test]
    async fn existing_entries_are_never_unlinked() {
        let dir = Directory::new(); let path = dir.0.join("gate.sock");
        for kind in ["file", "symlink", "live"] {
            let listener = match kind {
                "file" => { fs::write(&path, b"preserve").unwrap(); None }
                "symlink" => { std::os::unix::fs::symlink("missing", &path).unwrap(); None }
                _ => Some(std::os::unix::net::UnixListener::bind(&path).unwrap()),
            };
            let before = fs::symlink_metadata(&path).unwrap();
            assert!(Socket::bind(&path).is_err());
            assert!(crate::control::bind(&path).is_err());
            let after = fs::symlink_metadata(&path).unwrap();
            assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
            drop(listener); fs::remove_file(&path).unwrap();
        }
    }

    #[tokio::test]
    async fn control_bind_failure_rolls_back_only_the_new_main_socket() {
        let dir = Directory::new(); let path = dir.0.join("gate.sock");
        let control = dir.0.join("control.sock"); fs::write(&control, b"preserve").unwrap();
        for _ in 0..2 {
            let config = protocol::interfaces::runtime_gate::Config {
                socket_path: path.clone(), targets: Default::default(),
                control_socket_path: Some(control.clone()), max_connections: 1,
                max_timeout_seconds: None, exports: vec![],
            };
            let mut emergency = mrc_emergency::Boundary::from_environment(mrc_emergency::Entry::MrcRuntimeGate, env!("CARGO_PKG_VERSION"));
            // A second startup reaches control binding too: the first released its lock.
            assert_eq!(crate::serve(config, &mut emergency).await.unwrap_err().raw_os_error(), Some(libc::EADDRINUSE));
            assert!(!path.exists()); assert_eq!(fs::read(&control).unwrap(), b"preserve");
        }
    }

    #[tokio::test]
    async fn cleanup_removes_only_the_bound_socket_and_handles_absence() {
        let dir = Directory::new(); let path = dir.0.join("gate.sock");
        let socket = Socket::bind(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        drop(socket); assert!(!path.exists());
        let mut socket = crate::control::bind(&path).unwrap(); fs::remove_file(&path).unwrap();
        socket.remove().unwrap();
    }

    #[tokio::test]
    async fn cleanup_preserves_replacement_files_symlinks_and_sockets() {
        let dir = Directory::new(); let path = dir.0.join("gate.sock");
        for control in [false, true] {
            for kind in ["file", "symlink", "socket"] {
                let mut socket = if control { crate::control::bind(&path) } else { Socket::bind(&path) }.unwrap();
                let moved = dir.0.join("original.sock"); fs::rename(&path, &moved).unwrap();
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
    }
}
