//! Foreground transfer between named runtime launchers.
use crate::failure::Failure;
use nix::libc;
use mrc_entry_config::collection::{Collection, Destination};
use std::{path::{Path, PathBuf}, ffi::OsString, io, os::unix::process::CommandExt};
use serde::{Deserialize, Serialize};

pub fn destination<'a>(collection: Option<&'a Collection>, name: &str) -> Result<Option<&'a Destination>, Failure> {
    match collection {
        Some(entries) => entries.get(name).map(Some)
            .map_err(|e| Failure::new("input_invalid", false).native(e)),
        None => Err(Failure::new("input_invalid", false)
            .context("reason", "Create an environment binding in the selected environments.yaml")),
    }
}

/// Standalone shell entry: the caller owns the reference file until return. Interactive
/// transitions use Transfer instead, after detaching the source CLI.
pub fn spawn_runtime(
    name: &str,
    dest: &mrc_entry_config::collection::Destination,
    handoff: &Path,
) -> Result<tokio::process::Child, Failure> {
    let mut command = launcher(name, dest)?;
    command.env("MRC_SOURCE_HANDOFF", handoff);
    command.spawn().map_err(|e| Failure::new("spawn_failed", false).context("launcher", &dest.launcher).native(e))
}

pub(crate) fn launcher(name: &str, dest: &Destination) -> Result<tokio::process::Command, Failure> {
    let registry = mrc_entry_config::collection::path().map_err(|e| Failure::new("input_invalid", false).native(e))?;
    let mut command = tokio::process::Command::from(destination_command(name, dest, &registry));
    if let Some(fd) = lease_fd().map_err(|e| Failure::new("input_invalid", false).native(e))? {
        unsafe { command.pre_exec(move || close_on_exec(fd)); }
    }
    command.kill_on_drop(true);
    Ok(command)
}
fn lease_fd() -> io::Result<Option<i32>> {
    std::env::var_os("MRC_CLIENT_LEASE_FD").map(|value| value.to_str().and_then(|s| s.parse::<i32>().ok()).filter(|n| *n > 2)
        .ok_or_else(|| io::Error::other("invalid client lease fd"))).transpose()
}
fn close_on_exec(fd: i32) -> io::Result<()> {
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}
fn destination_command(name: &str, dest: &Destination, registry: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(&dest.launcher);
    for key in [RETURN_INPUT_GUARD, "MRC_SOURCE_HANDOFF", "MRC_CLIENT_LEASE_FD", "MRC_COMPONENT_BIN_DIRECTORY", "MRC_WIZARD_ATTACHED", "MRC_EMERGENCY_STATE_HOME", "MRC_ERROR_UPSTREAM", "MRC_ERROR_SOCKET"] {
        command.env_remove(key);
    }
    command.env("MRC_REGISTRY_PATH", registry).env("MRC_FOREGROUND_CLIENT", "1")
        .env("MRC_ENTRY_NAME", name).env("MRC_ENTRY_PATH", &dest.entry);
    command
}

/// An exact source invocation, not a running client. No UI or runtime state is retained.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reopen {
    pub binary: PathBuf,
    pub args: Vec<OsString>,
    pub entry: PathBuf,
    pub name: Option<String>,
}
impl Reopen {
    /// Preflight only: do not pin an inode or fall back to another installation.
    /// Actual exec can still fail if the path or its interpreter changes later.
    pub fn validate(&self) -> io::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        if !self.binary.is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "source executable must be absolute"));
        }
        if !std::fs::metadata(&self.binary)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "source executable must be a regular file"));
        }
        let path = std::ffi::CString::new(self.binary.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "source executable contains NUL"))?;
        if unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn command(&self, registry: &Path) -> std::process::Command {
        let mut command = std::process::Command::new(&self.binary);
        command.args(&self.args).env("MRC_ENTRY_PATH", &self.entry).env("MRC_REGISTRY_PATH", registry)
            .env("MRC_FOREGROUND_CLIENT", "1").env_remove("MRC_SOURCE_HANDOFF").env_remove("MRC_CLIENT_LEASE_FD")
            .env_remove(RETURN_INPUT_GUARD);
        if let Some(name) = &self.name { command.env("MRC_ENTRY_NAME", name); } else { command.env_remove("MRC_ENTRY_NAME"); }
        command
    }
}
/// A plain switch has no handoff. A visit has an opaque reference payload and one return attachment.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub registry: PathBuf,
    pub name: String,
    pub destination: Destination,
    pub reopen: Reopen,
    pub handoff: Option<serde_json::Value>,
}
const MAX_PLAN: u64 = 256 * 1024;
/// Internal return boundary, bound to the exec-reopened process (not descendants).
pub(crate) const RETURN_INPUT_GUARD: &str = "MRC_RETURN_INPUT_GUARD";
impl Transfer {
    /// Run only after the source session and its async runtime have closed.
    pub fn replace(self) -> io::Error {
        if let Err(error) = lease_fd().and_then(|fd| fd.map(close_on_exec).transpose().map(|_| ())) { return error; }
        if self.handoff.is_none() {
            let error = destination_command(&self.name, &self.destination, &self.registry).exec();
            eprintln!("Could not launch {}: {error}. Reopening source attachment.", self.name);
            return self.reopen.command(&self.registry).exec();
        }
        // The helper inherits only the launch plan; it does not initialize a CLI or contact services.
        let result = (|| -> io::Result<io::Error> {
            use std::io::Write;
            let bytes = serde_json::to_vec(&self)?;
            if bytes.len() as u64 > MAX_PLAN { return Err(io::Error::other("switch plan exceeds 256 KiB")); }
            let mut file = tempfile::NamedTempFile::new()?;
            file.write_all(&bytes)?; file.flush()?;
            let (_, path) = file.keep().map_err(|e| e.error)?;
            let helper = self.reopen.binary.with_file_name("mrc-switch");
            let error = std::process::Command::new(helper).arg(&path).exec();
            let _ = std::fs::remove_file(&path);
            Ok(error)
        })();
        let error = match result { Ok(error) | Err(error) => error };
        eprintln!("Could not start return helper: {error}. Reopening source attachment.");
        self.reopen.command(&self.registry).exec()
    }
    pub fn read_plan(path: &Path) -> io::Result<Self> {
        use std::io::Read;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
        let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other("switch plan is not a private file owned by this user"));
        }
        let mut bytes = Vec::new(); file.take(MAX_PLAN + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_PLAN { return Err(io::Error::other("switch plan exceeds 256 KiB")); }
        let plan: Self=serde_json::from_slice(&bytes)?;
        if plan.handoff.is_none() || !mrc_entry_config::collection::valid(&plan.name)
            || ![&plan.registry,&plan.destination.entry,&plan.destination.launcher,&plan.reopen.entry,&plan.reopen.binary].iter().all(|p|p.is_absolute()) {
            return Err(io::Error::other("invalid visit launch plan"));
        }
        // The plan is single-use. Its separately generated destination reference survives until return.
        std::fs::remove_file(path)?;
        Ok(plan)
    }
    /// One-level visit. The source CLI has already been replaced by this helper.
    pub fn visit(self) -> io::Error {
        let result = (|| -> io::Result<std::process::ExitStatus> {
            let payload = self.handoff.as_ref().ok_or_else(|| io::Error::other("visit requires source reference"))?;
            let context = write_context(payload).map_err(|e| io::Error::other(format!("{}: {:?}", e.code, e.facts)))?;
            let mut command = destination_command(&self.name, &self.destination, &self.registry);
            command.env("MRC_SOURCE_HANDOFF", context.path()).env("MRC_VISIT_ACTIVE", "1");
            // In cooked mode a terminal-generated interrupt reaches the foreground group.
            // The waiter must not die with the destination or leave its return attachment behind.
            let terminal = TerminalRestore::capture();
            let old_int = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
            let old_quit = unsafe { libc::signal(libc::SIGQUIT, libc::SIG_IGN) };
            unsafe { command.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL); libc::signal(libc::SIGQUIT, libc::SIG_DFL); Ok(())
            }); }
            let result = command.status();
            unsafe { libc::signal(libc::SIGINT, old_int); libc::signal(libc::SIGQUIT, old_quit); }
            drop(terminal);
            result
        })();
        match result {
            Ok(status) if status.success() => {},
            Ok(status) => eprintln!("Destination {} ended: {status}.", self.name),
            Err(error) => eprintln!("Could not visit {}: {error}.", self.name),
        }
        println!("Returning to the previous attachment.");
        self.reopen.command(&self.registry).env_remove("MRC_VISIT_ACTIVE")
            .env(RETURN_INPUT_GUARD, std::process::id().to_string()).exec()
    }
}
pub(crate) struct TerminalRestore(Option<libc::termios>);
impl TerminalRestore {
    pub(crate) fn capture() -> Self {
        let mut value = std::mem::MaybeUninit::uninit();
        let saved = unsafe { if libc::tcgetattr(0, value.as_mut_ptr()) == 0 { Some(value.assume_init()) } else { None } };
        Self(saved)
    }
}
impl Drop for TerminalRestore {
    fn drop(&mut self) { if let Some(value) = &self.0 { unsafe { libc::tcsetattr(0, libc::TCSANOW, value); } } }
}

pub fn write_context(context: &impl serde::Serialize) -> Result<tempfile::NamedTempFile, Failure> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new()
        .map_err(|e| Failure::new("session_failed", false).native_error(&e))?;
    let bytes = serde_json::to_vec(context).map_err(|_| Failure::new("session_failed", false))?;
    if bytes.len() > protocol::interfaces::handoff::MAX_CONTEXT {
        return Err(
            Failure::new("input_invalid", false).context("reason", "source handoff exceeds 64 KiB")
        );
    }
    file.write_all(&bytes)
        .map_err(|e| Failure::new("session_failed", false).native(e))?;
    file.flush()
        .map_err(|e| Failure::new("session_failed", false).native_error(&e))?;
    Ok(file)
}
