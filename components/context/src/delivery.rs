//! Bounded, checked POSIX descriptor delivery. Writes are unbuffered, so there
//! is no userspace flush left after the complete frame has been written.
use std::{io, os::fd::RawFd, time::{Duration, Instant}};

pub const OUTPUT_TIMEOUT: Duration = Duration::from_secs(5);

// Entry owns descriptors until process exit; no restoration/cleanup operation is needed.
pub struct Nonblocking;
impl Nonblocking {
    pub fn new(fd: RawFd) -> io::Result<Self> {
        let original = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if original < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, original | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }
}

pub fn wait(fd: RawFd, events: i16, timeout: Duration) -> io::Result<bool> {
    let mut descriptor = libc::pollfd { fd, events, revents:0 };
    let milliseconds = timeout.as_millis().saturating_add(1).min(i32::MAX as u128) as i32;
    let result = unsafe { libc::poll(&mut descriptor, 1, milliseconds) };
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted { return Ok(false); }
        return Err(error);
    }
    if descriptor.revents & libc::POLLNVAL != 0 {
        return Err(io::Error::other("descriptor invalid"));
    }
    Ok(result > 0) // HUP/ERR are resolved by the following read/write.
}

pub fn write_all(fd: RawFd, bytes: &[u8], deadline: Instant) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(io::ErrorKind::TimedOut.into());
        };
        if !wait(fd, libc::POLLOUT, remaining)? { continue; }
        let written = unsafe { libc::write(fd, bytes[offset..].as_ptr().cast(), bytes.len() - offset) };
        if written < 0 {
            let error = io::Error::last_os_error();
            if matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) { continue; }
            return Err(error);
        }
        if written == 0 { return Err(io::ErrorKind::WriteZero.into()); }
        offset += written as usize;
    }
    Ok(())
}

pub fn stdout(bytes: &[u8]) -> io::Result<()> {
    let _flags = Nonblocking::new(libc::STDOUT_FILENO)?;
    write_all(libc::STDOUT_FILENO, bytes, Instant::now() + OUTPUT_TIMEOUT)
}
