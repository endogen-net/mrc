//! Durable desired endpoints, and safe restoration of their Unix listeners.
use crate::registration::Advertisement;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};
use tokio::net::UnixListener;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub advertisement: Option<Advertisement>,
    pub deleting: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    endpoints: BTreeMap<String, Definition>,
}
pub fn path(directory: &Path, id: &str) -> String {
    directory
        .join(format!("out-{id}.sock"))
        .to_str()
        .expect("validated UTF-8 directory")
        .into()
}
pub fn load(directory: &Path) -> io::Result<BTreeMap<String, Definition>> {
    let bytes = match std::fs::read(directory.join("targets.json")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e),
    };
    let stored: Stored = serde_json::from_slice(&bytes).map_err(|e| {
        io::Error::other(format!(
            "unsupported/corrupt endpoint definitions (expected version 3): {e}"
        ))
    })?;
    if stored.version != 3 {
        return Err(io::Error::other("unsupported endpoint definitions"));
    }
    for (id, definition) in &stored.endpoints {
        protocol::output::identifier(id).map_err(io::Error::other)?;
        let socket = path(directory, id);
        protocol::interfaces::runtime_gate::socket(Path::new(&socket)).map_err(io::Error::other)?;
        if let Some(a) = &definition.advertisement {
            a.validate(id, &socket)?;
        }
    }
    Ok(stored.endpoints)
}
pub fn save(directory: &Path, definitions: &BTreeMap<String, Definition>) -> io::Result<()> {
    use io::Write;
    let bytes = serde_json::to_vec(&Stored {
        version: 3,
        endpoints: definitions.clone(),
    })?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join("targets.tmp"))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    std::fs::rename(
        directory.join("targets.tmp"),
        directory.join("targets.json"),
    )?;
    std::fs::File::open(directory)?.sync_all()
}
pub type Identity = (u64, u64);
pub fn identity(path: &Path) -> io::Result<Identity> {
    let m = std::fs::symlink_metadata(path)?;
    if !m.file_type().is_socket() || m.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("not an owned socket"));
    }
    Ok((m.dev(), m.ino()))
}
pub fn remove_owned(path: &Path, expected: Identity) -> io::Result<()> {
    match identity(path) {
        Ok(actual) if actual == expected => std::fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(io::Error::other("endpoint path changed owner or identity")),
    }
}
/// Never unlink a live listener or a non-socket. Nonblocking connect avoids
/// hanging on a full accept backlog; only ECONNREFUSED establishes a stale node.
pub fn bind(path: &Path) -> io::Result<(UnixListener, Identity)> {
    match identity(path) {
        Ok(expected) => {
            let raw = unsafe {
                libc::socket(
                    libc::AF_UNIX,
                    libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                    0,
                )
            };
            if raw < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            let address = std::os::unix::net::SocketAddr::from_pathname(path)?;
            // SocketAddr's platform representation is not public: build sockaddr_un.
            use std::os::unix::ffi::OsStrExt;
            let bytes = address
                .as_pathname()
                .expect("pathname")
                .as_os_str()
                .as_bytes();
            let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
            address.sun_family = libc::AF_UNIX as _;
            for (to, from) in address.sun_path.iter_mut().zip(bytes) {
                *to = *from as _;
            }
            let result = unsafe {
                libc::connect(
                    fd.as_raw_fd(),
                    &address as *const _ as *const libc::sockaddr,
                    std::mem::size_of_val(&address) as _,
                )
            };
            let error = io::Error::last_os_error();
            if result == 0 || error.raw_os_error() != Some(libc::ECONNREFUSED) {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "endpoint still owned by a listener",
                ));
            }
            remove_owned(path, expected)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok((listener, identity(path)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_definition_store_round_trips_without_count_or_byte_caps() {
        let directory = tempfile::tempdir().unwrap();
        let definitions: BTreeMap<_, _> = (0..20_000)
            .map(|i| {
                (
                    format!("receiver-{i:05}"),
                    Definition {
                        advertisement: None,
                        deleting: i % 2 == 0,
                    },
                )
            })
            .collect();
        save(directory.path(), &definitions).unwrap();
        assert!(
            std::fs::metadata(directory.path().join("targets.json"))
                .unwrap()
                .len()
                > 1024 * 1024
        );
        let restored = load(directory.path()).unwrap();
        assert_eq!(restored.len(), definitions.len());
        for (id, definition) in definitions {
            assert_eq!(restored[&id].deleting, definition.deleting);
        }
    }

    #[tokio::test]
    async fn restores_stale_nodes_but_never_overwrites_a_live_listener_or_other_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("receiver.sock");
        let (listener, identity) = bind(&path).unwrap();
        assert!(bind(&path).is_err());
        assert_eq!(super::identity(&path).unwrap(), identity);
        drop(listener);
        let (restored, _) = bind(&path).unwrap();
        drop(restored);
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "not a socket").unwrap();
        assert!(bind(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a socket");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("missing", &path).unwrap();
        assert!(bind(&path).is_err());
        assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
    #[test]
    fn desired_deletion_survives_restart_and_legacy_or_corrupt_files_fail_visibly() {
        let directory = tempfile::tempdir().unwrap();
        let definitions = BTreeMap::from([(
            "receiver".into(),
            Definition {
                advertisement: None,
                deleting: true,
            },
        )]);
        save(directory.path(), &definitions).unwrap();
        assert!(load(directory.path()).unwrap()["receiver"].deleting);
        for data in [
            "[\"receiver\"]",
            "{\"version\":99,\"endpoints\":{}}",
            "{\"version\":2,\"endpoints\":{}}",
            "not JSON",
        ] {
            std::fs::write(directory.path().join("targets.json"), data).unwrap();
            assert!(load(directory.path()).is_err());
        }
    }
}
