//! Linux service inspection. Endpoints establish liveness; signalling additionally
//! requires proof that the process belongs to this private runtime.
use super::*;
use std::{
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::fs::{FileTypeExt, MetadataExt},
    },
    time::{Duration, Instant},
};

fn started(pid: i32) -> Result<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .context("missing process start time")?
        .into())
}
fn boot() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .into())
}
fn record(state: &Path, name: &str) -> PathBuf {
    state.join("services").join(format!("{name}.json"))
}
pub fn remember(state: &Path, name: &str, pid: u32) -> Result<()> {
    let path = record(state, name);
    fs::create_dir_all(path.parent().unwrap())?;
    // An immediate startup failure will be reported by the child wait/probe.
    let Ok(start) = started(pid as i32) else {
        return Ok(());
    };
    write(
        &path,
        &serde_json::to_vec(&json!({"pid":pid,"start":start,"boot":boot()?}))?,
    )
}

struct Service {
    name: &'static str,
    bin: &'static str,
    socket: PathBuf,
    flag: &'static str,
    argument: PathBuf,
}
struct Observation {
    pid: Option<i32>,
    status: String,
    absent: bool,
}
fn inspect(path: &Path, name: &str) -> Observation {
    if let Err(e) = path.symlink_metadata() {
        if e.kind() == io::ErrorKind::NotFound {
            return Observation {
                pid: None,
                status: "stopped".into(),
                absent: true,
            };
        }
    }
    let stream = match runtime::connect(path) {
        Ok(s) => s,
        Err(e) => {
            return Observation {
                pid: None,
                status: match e.kind() {
                    io::ErrorKind::NotFound => "stopped".into(),
                    io::ErrorKind::ConnectionRefused => "connection refused".into(),
                    _ => e.to_string(),
                },
                absent: e.kind() == io::ErrorKind::NotFound,
            }
        }
    };
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of_val(&cred) as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut size,
        )
    };
    let status = match runtime::inspect_socket(stream, path, name) {
        Ok(()) => "responding".into(),
        Err(e) => format!("probe failed ({e})"),
    };
    Observation {
        pid: (rc == 0 && cred.pid > 0).then_some(cred.pid),
        status,
        absent: false,
    }
}
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}
// A private executable path alone is not ownership proof. Callers also require
// a runtime lease, a launch record, or a freshly observed private socket peer.
fn private_image(pid: i32, data: &Path) -> Option<PathBuf> {
    let dir = PathBuf::from(format!("/proc/{pid}"));
    if !dir
        .metadata()
        .is_ok_and(|m| m.uid() == unsafe { libc::geteuid() })
    {
        return None;
    }
    let exe = fs::read_link(dir.join("exe")).ok()?;
    let raw = exe.as_os_str().as_bytes();
    let raw = raw.strip_suffix(b" (deleted)").unwrap_or(raw);
    let exe = Path::new(std::ffi::OsStr::from_bytes(raw));
    let private = |exe: &Path| {
        let current = exe
            .strip_prefix(data.join("runtime/bin"))
            .ok()
            .is_some_and(|rel| rel.components().count() == 1);
        let legacy = exe
            .strip_prefix(data.join("releases"))
            .ok()
            .is_some_and(|rel| {
                let mut parts = rel.iter();
                parts.next().is_some_and(|id| {
                    id.len() == 24 && id.as_bytes().iter().all(u8::is_ascii_hexdigit)
                }) && parts.next() == Some(std::ffi::OsStr::new("bin"))
                    && parts.as_path().components().count() == 1
            });
        let component = exe.file_name().and_then(|name| name.to_str())
            .is_some_and(|name| name == "mrcd" || name.starts_with("mrc-"));
        let shared = component && env::current_exe().ok()
            .is_some_and(|launcher| exe.parent() == launcher.parent());
        current || legacy || shared
    };
    if private(exe) {
        return Some(exe.to_owned());
    }
    // Earlier private installations and test fixtures can use scripts.
    let interpreter = exe.file_name()?.to_string_lossy();
    if interpreter.starts_with("python") || matches!(interpreter.as_ref(), "sh" | "dash" | "bash") {
        let cmd = fs::read(dir.join("cmdline")).ok()?;
        let script = Path::new(std::ffi::OsStr::from_bytes(cmd.split(|b| *b == 0).nth(1)?));
        if private(script) {
            return Some(script.to_owned());
        }
    }
    None
}
impl Service {
    fn matches(&self, pid: i32, data: &Path) -> bool {
        if !private_image(pid, data)
            .is_some_and(|p| p.file_name() == Some(std::ffi::OsStr::new(self.bin)))
        {
            return false;
        }
        fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmd| {
            let words = cmd.split(|b| *b == 0).collect::<Vec<_>>();
            words.windows(2).any(|w| {
                w[0] == self.flag.as_bytes() && w[1] == self.argument.as_os_str().as_bytes()
            })
        })
    }
}
fn holds_lease(pid: i32, data: &Path) -> bool {
    let Ok(lease) = data.join("runtime.lock").metadata() else {
        return false;
    };
    fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
        fds.flatten()
            .any(|fd| fd.path().metadata().is_ok_and(|m| same_file(&lease, &m)))
    })
}
fn recorded(pid: i32, state: &Path, name: &str) -> bool {
    let Ok(r) = load(&record(state, name)) else {
        return false;
    };
    r["pid"] == pid
        && started(pid).is_ok_and(|s| r["start"] == s)
        && boot().is_ok_and(|s| r["boot"] == s)
}
fn owners(s: &Service, data: &Path, state: &Path, peer: Option<i32>) -> Result<Vec<i32>> {
    let mut result = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        if s.matches(pid, data)
            && (holds_lease(pid, data) || recorded(pid, state, s.name) || (peer == Some(pid) && private_image(pid,data).is_some_and(|p|p.starts_with(data))))
        {
            result.push(pid)
        }
    }
    Ok(result)
}
fn wait_stopped(fd: &OwnedFd, timeout: Duration) -> Result<bool> {
    let until = Instant::now() + timeout;
    loop {
        let mut poll = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = until.saturating_duration_since(Instant::now()).as_millis() as i32;
        let n = unsafe { libc::poll(&mut poll, 1, ms) };
        if n > 0 && poll.revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            return Ok(true);
        }
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e.into());
        }
        ensure!(n == 0, "invalid process wait result");
        return Ok(false);
    }
}
fn signal(fd: &OwnedFd, signal: i32) -> Result<()> {
    let rc = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if rc < 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e.into());
        }
    }
    Ok(())
}
fn stop_one(pid: i32, s: &Service, data: &Path, state: &Path) -> Result<()> {
    stop_verified(pid, s.name, || {
        s.matches(pid, data)
            && (holds_lease(pid, data)
                || recorded(pid, state, s.name)
                || (private_image(pid,data).is_some_and(|p|p.starts_with(data)) && inspect(&s.socket, s.name).pid == Some(pid)))
    })
}
fn stop_verified(pid: i32, name: &str, verify: impl FnOnce() -> bool) -> Result<()> {
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if raw < 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        return Err(e.into());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
    if wait_stopped(&fd, Duration::ZERO)? {
        return Ok(());
    }
    // Recheck identity after pinning the PID, never signal a reused PID.
    ensure!(verify(), "{name} owner changed before shutdown");
    signal(&fd, libc::SIGTERM)?;
    if wait_stopped(&fd, Duration::from_secs(15))? {
        return Ok(());
    }
    // The pidfd still pins the verified owner, never a reused numeric PID.
    eprintln!("{name} PID {pid}: still running after 15s; forcing shutdown");
    signal(&fd, libc::SIGKILL)?;
    ensure!(
        wait_stopped(&fd, Duration::from_secs(5))?,
        "{name} PID {pid}: shutdown unconfirmed"
    );
    Ok(())
}
fn runtime_users(data: &Path) -> Result<Vec<i32>> {
    let mut result = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        if pid != std::process::id() as i32
            && private_image(pid, data).is_some()
            && holds_lease(pid, data)
        {
            result.push(pid);
        }
    }
    Ok(result)
}
fn clean_socket(path: &Path) -> Result<bool> {
    let before = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let uid = unsafe { libc::geteuid() };
    ensure!(
        before.file_type().is_socket() && before.uid() == uid,
        "not an owned socket"
    );
    let parent = path.parent().context("missing socket parent")?.metadata()?;
    ensure!(
        parent.is_dir() && parent.uid() == uid,
        "not an owned socket directory"
    );
    match runtime::connect(path) {
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
        Ok(_) => bail!("endpoint is still live; preserved"),
    }
    // Refusal alone also occurs between bind and listen. Protect those sockets.
    // Accepted connections may outlive the listener: connected clients do not
    // prevent cleanup after the service has exited.
    for line in fs::read("/proc/net/unix")?.split(|b| *b == b'\n').skip(1) {
        let mut rest = line;
        let mut state = &[][..];
        for column in 0..7 {
            rest = rest.trim_ascii_start();
            let end = rest
                .iter()
                .position(u8::is_ascii_whitespace)
                .unwrap_or(rest.len());
            if column == 5 {
                state = &rest[..end];
            }
            rest = &rest[end..];
        }
        let bound = rest.trim_ascii_start();
        let same = bound == path.as_os_str().as_bytes()
            || fs::symlink_metadata(Path::new(std::ffi::OsStr::from_bytes(bound)))
                .is_ok_and(|m| same_file(&before, &m));
        ensure!(
            !same || state == b"03" || state == b"04",
            "socket is still bound; preserved"
        );
    }
    let after = path.symlink_metadata()?;
    ensure!(
        same_file(&before, &after) && after.uid() == uid && after.file_type().is_socket(),
        "socket changed during cleanup; preserved"
    );
    fs::remove_file(path)?;
    Ok(true)
}
fn clean_service(s: &Service) -> Result<bool> {
    let mut cleaned = clean_socket(&s.socket)?;
    if s.name == "broker" {
        // Remove only Broker's transient output sockets, never targets.json,
        // lock files, retained output or arbitrary files in the directory.
        match fs::read_dir(&s.argument) {
            Ok(entries) => {
                for entry in entries {
                    let path = entry?.path();
                    let name = path.file_name().unwrap().as_bytes();
                    if name.starts_with(b"out-") && name.ends_with(b".sock") {
                        cleaned |= clean_socket(&path)?;
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(cleaned)
}
fn row(name: &str, pid: Option<i32>, status: &str, path: &Path) {
    println!(
        "{name:<9} {:>7}  {status:<20} {}",
        pid.map(|p| p.to_string()).unwrap_or_else(|| "—".into()),
        path.display()
    )
}
fn heading(group: &str) {
    println!("{group}\nSERVICE       PID  STATUS               ENDPOINT")
}
fn layout(cfg: &Path, host: PathBuf, broker: PathBuf, gate: PathBuf) -> Vec<Service> {
    vec![
        Service {
            name: "host",
            bin: "mrcd",
            socket: host.clone(),
            flag: "--socket",
            argument: host,
        },
        Service {
            name: "broker",
            bin: "mrc-broker",
            socket: broker.join("control.sock"),
            flag: "--directory",
            argument: broker,
        },
        Service {
            name: "gate",
            bin: "mrc-runtime-gate",
            socket: gate,
            flag: "--config",
            argument: cfg.join("gate.json"),
        },
    ]
}

pub fn manage(data: &Path, cfg: &Path, state: &Path, _run: &Path, stop: bool, explicit_entry: Option<&Path>, entry:&mrc_entry_config::Entry
) -> Result<()> {
    let _guard = if stop && data.is_dir() {
        Some(lock(&data.join("install.lock"))?)
    } else {
        None
    };
    let startup = state.join("startup.lock");
    let _startup = if stop && startup.exists() {
        Some(lock(&startup)?)
    } else {
        None
    };
    let physical = data.canonicalize().unwrap_or_else(|_| data.to_owned());
    let broker=entry.resource_path("broker.socket_path")?;
    let directory=entry.resource_path("broker.directory")?;
    ensure!(broker==directory.join("control.sock"),"Broker resource directory/socket disagree");
    let services=layout(cfg,entry.resource_path("host.socket_path")?,directory,entry.resource_path("gate.socket_path")?);
    heading("Wizard");
    let mut failures = Vec::new();
    for s in services {
        let obs = inspect(&s.socket, s.name);
        let pids = owners(&s, &physical, state, obs.pid)?;
        if stop {
            let mut errors = Vec::new();
            for pid in &pids {
                if let Err(e) = stop_one(*pid, &s, &physical, state) {
                    errors.push(format!("PID {pid}: {e:#}"));
                }
            }
            let mut cleaned = false;
            if errors.is_empty() {
                match clean_service(&s) {
                    Ok(value) => cleaned = value,
                    Err(e) => errors.push(format!("cleanup: {e:#}")),
                }
            }
            let after = inspect(&s.socket, s.name);
            if !after.absent {
                errors.push(format!("endpoint remains ({})", after.status));
            }
            let status = if !errors.is_empty() {
                format!("incomplete: {}", errors.join("; "))
            } else if cleaned {
                "stopped, cleaned".into()
            } else {
                "stopped".into()
            };
            row(s.name, after.pid, &status, &s.socket);
            if errors.is_empty() {
                match fs::remove_file(record(state, s.name)) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => errors.push(format!("process record cleanup: {e}")),
                }
            }
            failures.extend(errors.into_iter().map(|e| format!("{}: {e}", s.name)));
        } else {
            let pid = obs.pid.or_else(|| pids.first().copied());
            row(
                s.name,
                pid,
                if obs.absent && pid.is_some() {
                    "running, no endpoint"
                } else {
                    &obs.status
                },
                &s.socket,
            )
        }
    }
    if stop {
        // Services may leave an attached CLI (or another private component)
        // alive. Those processes inherit the same lease and block installation.
        for pid in runtime_users(&physical)? {
            match stop_verified(pid, "private runtime client", || {
                private_image(pid, &physical).is_some() && holds_lease(pid, &physical)
            }) {
                Ok(()) => println!("Private runtime client PID {pid}: stopped"),
                Err(e) => failures.push(format!("private runtime client PID {pid}: {e:#}")),
            }
        }
        // Keep the inode: unlinking a lock would bypass rather than release it.
        // install.lock still excludes new attachments throughout this check.
        let _lease = if data.join("runtime.lock").exists() {
            let lease = File::options()
                .read(true)
                .write(true)
                .open(data.join("runtime.lock"))?;
            if let Err(e) = flock(&lease, libc::LOCK_EX | libc::LOCK_NB) {
                failures.push(format!(
                    "runtime lease still held; shutdown incomplete: {e:#}"
                ));
            }
            Some(lease)
        } else {
            None
        };
        ensure!(
            failures.is_empty(),
            "Private Wizard shutdown incomplete: {}",
            failures.join("; ")
        );
        println!("All private Wizard clients and services stopped; stale sockets cleaned; runtime lease released. Saved data retained.");
        return Ok(());
    }
    println!();
    heading("Ordinary MRC");
    let path=match super::ordinary_entry(explicit_entry) {
        Ok(Some(path))=>path,
        Ok(None)=>{println!("No ordinary runtime is registered.");return Ok(());},
        Err(error)=>{println!("Ordinary installation unavailable: {error:#}");return Ok(());},
    };
    match bindings::installation(&path) {
        Ok(config) => {
            for name in ["host", "broker"] {
                if let Some(socket) = config[name]
                    .as_str()
                    .map(Path::new)
                    .filter(|p| p.is_absolute())
                {
                    let obs = inspect(socket, name);
                    row(name, obs.pid, &obs.status, socket)
                } else {
                    println!(
                        "{name}: no configured absolute endpoint in {}",
                        path.display()
                    )
                }
            }
        }
        Err(e) => println!("Ordinary installation unavailable: {e:#}"),
    }
    Ok(())
}
