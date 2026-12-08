//! Host-local entry failures and entry-owned escalation of required Error-path loss.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{fs::{DirBuilder, File}, io::{self, Write},
    os::{fd::{AsRawFd, FromRawFd}, unix::fs::{DirBuilderExt, MetadataExt}},
    path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Entry { MrcCli, Mrcd, MrcSubmit, MrcRuntimeGate, MrcBroker, MrcError, MrcWizard, MrcMonitor, MrcCrond, MrcCron }
impl Entry {
    fn name(self) -> &'static str { match self { Self::MrcCli => "mrc-cli", Self::Mrcd => "mrcd", Self::MrcSubmit => "mrc-submit", Self::MrcRuntimeGate => "mrc-runtime-gate", Self::MrcBroker => "mrc-broker", Self::MrcError => "mrc-error", Self::MrcWizard => "mrc-wizard", Self::MrcCrond => "mrc-crond", Self::MrcCron => "mrc-cron", Self::MrcMonitor => "mrc-monitor" } }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase { Startup, Preparation, ErrorVerification, ErrorRetention, Operation }

/// Versioned local storage format, shared with offline recovery readers.
/// Facts are deliberately supplied by the owner: never collect argv or environment.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub protocol: String,
    pub version: u32,
    pub record_id: String,
    pub instance_id: String,
    pub component: Entry,
    pub component_version: String,
    pub pid: u32,
    pub time_unix_ms: u64,
    pub phase: Phase,
    pub code: String,
    pub trace_id: Option<String>,
    pub facts: Map<String, Value>,
}

/// Resolve only host-local state. A nonempty relative XDG path is an error,
/// not permission to silently write somewhere else.
pub fn state_home(xdg: Option<PathBuf>, home: Option<PathBuf>) -> io::Result<PathBuf> {
    let path = match xdg.filter(|p| !p.as_os_str().is_empty()) {
        Some(path) => path,
        None => home.filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Neither XDG_STATE_HOME nor HOME is available"))?
            .join(".local/state"),
    };
    if !path.is_absolute() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Emergency state location must be absolute"));
    }
    Ok(path)
}

/// One journal per entry process instance. No I/O until an actual failure.
/// Keep this value at the entry owner. Verification ends ordinary preparation
/// journaling; entry owners retain only required-retention escalation authority.
/// Never pass the journal to runtime children.
pub struct Journal {
    entry: Entry,
    component_version: String,
    instance_id: String,
    state: io::Result<PathBuf>,
    instance_root:bool,
    file: Option<File>,
    failed: bool,
}
impl Journal {
    pub fn from_environment(entry: Entry, version: &str) -> Self {
        Self::new(entry, version, state_home(std::env::var_os("MRC_EMERGENCY_STATE_HOME").or_else(|| std::env::var_os("XDG_STATE_HOME")).map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from)))
    }
    /// Explicit host-local state location, also used by isolated tests.
    pub fn at_state_home(entry: Entry, version: &str, state: PathBuf) -> Self {
        Self::new(entry, version, state_home(Some(state), None))
    }
    pub fn at_instance_state(entry:Entry,version:&str,state:PathBuf)->Self{
        let mut journal=Self::at_state_home(entry,version,state);
        journal.instance_root=true;
        journal
    }
    fn new(entry: Entry, version: &str, state: io::Result<PathBuf>) -> Self {
        Self { entry, component_version: version.into(), instance_id: uuid::Uuid::new_v4().to_string(),
            state, instance_root:false, file: None, failed: false }
    }
    /// Success means the complete JSON line and directory entry were synced.
    /// On failure the tail may be partial; never retry into a damaged journal.
    pub fn record(&mut self, phase: Phase, code: &str, trace_id: Option<&str>, facts: Map<String, Value>) -> io::Result<()> {
        if self.failed { return Err(io::Error::other("Emergency journal previously failed; retention unconfirmed")); }
        let result = self.append(phase, code, trace_id, facts);
        if result.is_err() { self.failed = true; }
        result
    }
    /// Entry owners only: retain both the failed-delivery facts and original
    /// evidence. Chunked JSONL avoids an unbounded in-memory error envelope.
    pub fn retention_failure(&mut self, trace: Option<&str>, mut facts: Value, reader: &mut dyn std::io::Read) -> io::Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use sha2::{Digest, Sha256};
        let group = uuid::Uuid::new_v4().to_string();
        facts["evidence_id"] = group.clone().into();
        self.record(Phase::ErrorRetention, "error_path_failed", trace, facts.as_object().ok_or_else(|| io::Error::other("failure facts must be an object"))?.clone())?;
        let mut buffer = [0; 32768];
        let mut offset = 0u64;
        let mut digest = Sha256::new();
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    self.record(Phase::ErrorRetention, "error_evidence_chunk", trace, serde_json::json!({
                        "evidence_id":group,"offset":offset,"data_base64":STANDARD.encode(&buffer[..n])
                    }).as_object().unwrap().clone())?;
                    offset += n as u64;
                    digest.update(&buffer[..n]);
                },
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    self.record(Phase::ErrorRetention, "error_evidence_end", trace, serde_json::json!({
                        "evidence_id":group,"bytes":offset,"complete":false,"failure":error.to_string()
                    }).as_object().unwrap().clone())?;
                    return Err(error);
                }
            }
        }
        self.record(Phase::ErrorRetention, "error_evidence_end", trace, serde_json::json!({
            "evidence_id":group,"bytes":offset,"sha256":format!("{:x}",digest.finalize()),
            "complete":true,"meaning":"complete transfer of available evidence, not proof of source completeness"
        }).as_object().unwrap().clone())
    }
    fn append(&mut self, phase: Phase, code: &str, trace_id: Option<&str>, facts: Map<String, Value>) -> io::Result<()> {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
        let record = Record {
            protocol: "mrc-emergency".into(), version: 1, record_id: uuid::Uuid::new_v4().to_string(),
            instance_id: self.instance_id.clone(), component: self.entry,
            component_version: self.component_version.clone(), pid: std::process::id(),
            time_unix_ms: u64::try_from(time.as_millis()).map_err(io::Error::other)?,
            phase, code: code.into(), trace_id: trace_id.map(str::to_owned), facts,
        };
        let mut bytes = serde_json::to_vec(&record).map_err(io::Error::other)?;
        bytes.push(b'\n');
        if self.file.is_none() {
            let state = self.state.as_ref().map_err(|e| io::Error::new(e.kind(), e.to_string()))?;
            DirBuilder::new().recursive(true).mode(0o700).create(state)?;
            let base = File::open(state)?;
            let mrc = if self.instance_root {base} else {private_directory(&base, c"mrc", true)?};
            let directory = private_directory(&mrc, c"emergency", false)?;
            let name = std::ffi::CString::new(format!("{}-{}.jsonl", self.entry.name(), self.instance_id))
                .expect("fixed component name and UUID");
            let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(),
                libc::O_WRONLY | libc::O_APPEND | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600) };
            if fd < 0 { return Err(io::Error::last_os_error()); }
            let file = unsafe { File::from_raw_fd(fd) };
            directory.sync_all()?;
            self.file = Some(file);
        }
        let file = self.file.as_mut().expect("opened journal");
        file.write_all(&bytes)?;
        file.sync_all()
    }
}

// Allow the configured mrc root to relocate via a symlink. Validate the actual
// opened directory, then use its pinned fd for all child access so a later link
// replacement cannot redirect writes. Children still reject symlinks. Neither
// mode accepts foreign ownership or public permissions, or repairs permissions.
fn private_directory(parent: &File, name: &std::ffi::CStr, allow_relocation: bool) -> io::Result<File> {
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::AlreadyExists { return Err(error); }
    }
    let nofollow = if allow_relocation { 0 } else { libc::O_NOFOLLOW };
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(),
        libc::O_RDONLY | libc::O_DIRECTORY | nofollow | libc::O_CLOEXEC) };
    if fd < 0 { return Err(io::Error::last_os_error()); }
    let directory = unsafe { File::from_raw_fd(fd) };
    let metadata = directory.metadata()?;
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Emergency directory must be user-owned and private"));
    }
    parent.sync_all()?;
    Ok(directory)
}


/// Explicit application-owned failure scope. No I/O on construction or finish.
/// Service entries finish this before serving; never pass it to request handlers.
pub struct Boundary {
    journal: Option<Journal>,
    phase: Phase,
}
impl Boundary {
    pub fn new(journal: Journal) -> Self {
        Self { journal: Some(journal), phase: Phase::Startup }
    }
    pub fn from_environment(entry: Entry, version: &str) -> Self {
        Self::new(Journal::from_environment(entry, version))
    }
    /// Irreversible cutoff. Later failures cannot become startup emergencies.
    pub fn finish(&mut self) { self.journal = None; }
    /// Wizard alone retains otherwise-unrecorded failures of its own operation.
    /// External findings and already-persisted interaction outcomes do not enter it.
    pub fn operating(&mut self) { self.phase = Phase::Operation; }
    /// Retain one failure, then close this scope even when storage fails. No replay.
    /// Facts must be owner-selected and credential-safe, not raw args/config/data.
    pub fn failure(&mut self, code: &str, facts: Map<String, Value>) {
        if let Some(mut journal) = self.journal.take() {
            journal.record_or_stderr(self.phase, code, None, facts);
        }
    }
}
impl Journal {
    /// Shared final-channel policy for explicit entry owners. Never recurse.
    pub fn record_or_stderr(&mut self, phase: Phase, code: &str, trace: Option<&str>, facts: Map<String, Value>) {
        if let Err(error) = self.record(phase, code, trace, facts) {
            let _ = writeln!(io::stderr().lock(), "Emergency journal write failed; retention unconfirmed: {error}");
        }
    }
}
