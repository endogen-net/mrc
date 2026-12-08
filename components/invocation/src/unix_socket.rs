//! Startup recovery for filesystem Unix endpoints in a service-owned directory.
use std::{
    ffi::OsStr, fs, io,
    os::{fd::{AsRawFd, FromRawFd, OwnedFd}, unix::{ffi::OsStrExt, fs::{FileTypeExt, MetadataExt}}},
    path::Path,
};

/// Hold the directory lock across inspection, removal and the new bind.
/// Only needed when an ordinary bind finds an occupied name.
pub fn bind<T>(path: &Path, bind: impl Fn(&Path) -> io::Result<T>) -> io::Result<T> {
    match bind(path) {
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            let _guard = directory_lock(path)?;
            reclaim(path)?;
            bind(path)
        }
        result => result,
    }
}

pub(crate) fn directory_lock(path: &Path) -> io::Result<fs::File> {
    let parent = path.parent().ok_or_else(|| io::Error::other("missing socket directory"))?;
    let directory = fs::File::open(parent)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "unsafe socket directory"));
    }
    if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(directory)
}

pub(crate) fn reclaim(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    if !metadata.file_type().is_socket() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(io::ErrorKind::AddrInUse, "occupied socket path"));
    }
    let busy = || io::Error::new(io::ErrorKind::AddrInUse, "socket is still owned");
    let bytes = path.as_os_str().as_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.contains(&0) || bytes.len() >= address.sun_path.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid socket path"));
    }
    address.sun_family = libc::AF_UNIX as _;
    for (dst, src) in address.sun_path.iter_mut().zip(bytes) { *dst = *src as _; }
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 { return Err(io::Error::last_os_error()); }
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
    if unsafe { libc::connect(socket.as_raw_fd(), (&address as *const libc::sockaddr_un).cast(), length as _) } == 0 {
        return Err(busy());
    }
    let error = io::Error::last_os_error();
    if error.kind() != io::ErrorKind::ConnectionRefused { return Err(error); }

    // A socket between bind and listen also refuses connects. Compare raw path
    // bytes (including spaces) and inode aliases with the kernel's bound names.
    let same = |other: &fs::Metadata| (other.dev(), other.ino()) == (metadata.dev(), metadata.ino());
    for line in fs::read("/proc/net/unix")?.split(|b| *b == b'\n').skip(1) {
        let mut rest = line;
        let mut state = &[][..];
        for index in 0..7 {
            rest = rest.trim_ascii_start();
            let end = rest.iter().position(u8::is_ascii_whitespace).unwrap_or(rest.len());
            if index == 5 { state = &rest[..end]; }
            rest = &rest[end..];
        }
        let name = rest.trim_ascii_start();
        if state != b"03" && state != b"04" && (name == bytes ||
            fs::symlink_metadata(Path::new(OsStr::from_bytes(name))).is_ok_and(|m| same(&m))) {
            return Err(busy());
        }
    }
    if !same(&fs::symlink_metadata(path)?) { return Err(busy()); }
    fs::remove_file(path)
}
