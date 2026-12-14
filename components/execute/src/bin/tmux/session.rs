//! Each invocation is a short-lived tmux client. No default socket, session
//! search, current-client target, shell command construction or PID signalling.
use super::schema::KEYS;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use protocol::tools::Request;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;
const WAITING: &str = "printf '%s\\n' 'MRC · Waiting for a Run terminal. Detach with Ctrl+B then D.'; exec sleep infinity";
pub const MISSING: &str =
    "tmux is unavailable on the executor. Install tmux there or use exec for isolated commands.";
const FAILED: &str = "tmux operation failed or the window closed. Check terminal_list and terminal_read before retrying.";
const LIMIT: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    cwd: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Close {
    terminal: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    terminal: String,
    #[serde(default)]
    scrollback: u16,
    #[serde(default)]
    wait_ms: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    terminal: String,
    command: Option<String>,
    text: Option<String>,
    key: Option<String>,
    wait_ms: Option<u64>,
}

pub enum Input {
    Open(Option<String>),
    List,
    Read(Read),
    Write(Write),
    Close(String),
}
fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}
fn directory(path: &str) -> bool {
    Path::new(path).is_absolute() && path.len() <= 4096 && !path.contains('\0')
}
impl Input {
    pub fn parse(req: &Request) -> Result<Self> {
        fn data<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T> {
            serde_json::from_value(v.clone()).map_err(|_| "Invalid terminal arguments")
        }
        let v = &req.input;
        match req.operation.as_str() {
            "terminal_open" => {
                let Open { cwd } = data(v)?;
                if cwd.as_deref().is_some_and(|s| !directory(s)) {
                    return Err("cwd must be an absolute path of at most 4096 UTF-8 bytes without NUL");
                }
                Ok(Self::Open(cwd))
            }
            "terminal_list" => {
                data::<Empty>(v)?;
                Ok(Self::List)
            }
            "terminal_read" => {
                let r: Read = data(v)?;
                if !valid_id(&r.terminal) { return Err("terminal must be a handle returned by terminal_open"); }
                if r.scrollback > 500 { return Err("scrollback must be between 0 and 500"); }
                if r.wait_ms > 10000 { return Err("wait_ms must be between 0 and 10000"); }
                Ok(Self::Read(r))
            }
            "terminal_write" => {
                let w: Write = data(v)?;
                if !valid_id(&w.terminal) { return Err("terminal must be a handle returned by terminal_open"); }
                if w.wait_ms.unwrap_or(0) > 10000 { return Err("wait_ms must be between 0 and 10000"); }
                match (&w.command, &w.text, &w.key) {
                    (Some(s), None, None) | (None, Some(s), None)
                        if !s.is_empty() && s.len() <= 2048 && !s.chars().any(char::is_control) =>
                    {
                        ()
                    }
                    (None, None, Some(k)) if KEYS.contains(&k.as_str()) => (),
                    _ => {
                        return Err(
                            "Send one nonempty single-line command or literal text (at most 2048 bytes, no controls), or one supported key",
                        );
                    }
                }
                Ok(Self::Write(w))
            }
            "terminal_close" => {
                let Close { terminal } = data(v)?;
                if !valid_id(&terminal) && terminal != "all" {
                    return Err("Invalid terminal handle");
                }
                Ok(Self::Close(terminal))
            }
            _ => Err("Unknown terminal operation"),
        }
    }
}

pub struct Session {
    socket: String,
    prefix: String,
    owner: String,
    cwd: Option<String>,
}
impl Session {
    pub fn bind(req: &Request) -> Result<Self> {
        let binding = &req.config["tmux"];
        let run = binding["run_id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or("Missing Run terminal binding")?;
        // Imported profiles cannot use arbitrary paths, targets or tmux selectors.
        let (kind, id) = if let Some(goal) = binding["goal_id"].as_str() {
            ("g", goal)
        } else if let Some(session) = req.config["session_id"].as_str() {
            ("s", session)
        } else {
            ("r", run)
        };
        let uuid = uuid::Uuid::parse_str(id).map_err(|_| "Invalid terminal scope")?;
        let owner = binding["owner"].as_str().ok_or("Missing terminal owner")?;
        if owner != "remote" && owner_parts(owner).is_none() {
            return Err("Invalid terminal owner");
        }
        Ok(Self {
            socket: format!("mrc-{kind}-{}", uuid.simple()),
            prefix: format!("r{run}-"),
            cwd: req.config["cwd"].as_str().map(String::from),
            owner: owner.to_owned(),
        })
    }
    fn attach(&self) -> String {
        format!("tmux -L {} attach -r -E -t observe", self.socket)
    }
    fn client(&self) -> Command {
        let mut cmd = Command::new("tmux");
        cmd.env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("TMUX_TMPDIR")
            .args(["-L", &self.socket, "-f", "/dev/null"])
            .stdin(Stdio::null());
        cmd
    }
    fn output(&self, args: &[&str]) -> Result<std::process::Output> {
        self.client().args(args).output().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                MISSING
            } else {
                FAILED
            }
        })
    }
    fn call(&self, args: &[&str]) -> Result<String> {
        let out = self.output(args)?;
        if !out.status.success() {
            return Err(FAILED);
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
    fn ensure(&self) -> Result<()> {
        if self
            .output(&["has-session", "-t", "=observe"])?
            .status
            .success()
        {
            return Ok(());
        }
        // Keep only account/terminal defaults in the persistent tmux server.
        let mut cmd = self.client();
        cmd.env_clear();
        for key in [
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "PATH",
            "TZ",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let out = cmd
            .env("SHELL", "/bin/bash")
            .current_dir("/")
            .args([
                "new-session",
                "-d",
                "-x",
                "120",
                "-y",
                "32",
                "-s",
                "observe",
                "-n",
                "waiting",
                "/bin/bash",
                "-c",
                WAITING,
            ])
            .output()
            .map_err(|_| FAILED)?;
        if !out.status.success()
            && !self
                .output(&["has-session", "-t", "=observe"])?
                .status
                .success()
        {
            return Err(
                "Cannot create the Goal's tmux observer session. Check tmux and Bash on the executor.",
            );
        }
        Ok(())
    }
    fn owned(&self) -> Result<Vec<String>> {
        let out = self.output(&["list-windows", "-t", "=observe", "-F", "#{window_name}"])?;
        if !out.status.success() {
            let error = String::from_utf8_lossy(&out.stderr);
            if error.contains("no server running")
                || error.contains("No such file or directory")
                || error.contains("can't find session")
            {
                return Ok(vec![]);
            }
            return Err(FAILED);
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|s| s.strip_prefix(&self.prefix))
            .filter(|s| valid_id(s))
            .map(str::to_owned)
            .collect())
    }
    fn target(&self, id: &str) -> String {
        format!("=observe:={}{}", self.prefix, id)
    }
    fn state(&self, target: &str) -> Result<String> {
        let raw = self.call(&[
            "display-message",
            "-p",
            "-t",
            target,
            "#{window_name} #{@mrc_status}",
        ])?;
        let (name, state) = raw.trim_end_matches('\n').split_once(' ').ok_or(FAILED)?;
        if target != format!("=observe:={name}") {
            return Err(FAILED);
        }
        Ok(state.to_owned())
    }
    fn snapshot(&self, id: &str, wait: u64, scrollback: u16) -> Result<Value> {
        let target = self.target(id);
        let deadline = Instant::now() + Duration::from_millis(wait);
        let state = loop {
            let state = self.state(&target)?;
            if state.starts_with("ready:") || Instant::now() >= deadline {
                break state;
            }
            sleep(Duration::from_millis(60));
        };
        let start = if scrollback == 0 {
            "0".into()
        } else {
            format!("-{scrollback}")
        };
        let screen = self.call(&["capture-pane", "-p", "-t", &target, "-S", &start])?;
        let screen = screen.trim_end_matches('\n');
        let offset = screen.ceil_char_boundary(screen.len().saturating_sub(LIMIT));
        let (status, exit_code) = decode(&state);
        Ok(
            json!({"ok":true,"terminal":id,"status":status,"exit_code":exit_code,"screen":&screen[offset..],"truncated":offset>0}),
        )
    }
    fn open(&self, cwd: Option<String>) -> Result<Value> {
        let cwd = cwd.as_deref().or(self.cwd.as_deref()).unwrap_or("/");
        if !directory(cwd) || !Path::new(cwd).is_dir() {
            return Err("Working directory unavailable on the executor");
        }
        self.ensure()?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let name = format!("{}{id}", self.prefix);
        let exe = std::env::current_exe().map_err(|_| FAILED)?;
        // Multiple arguments force direct exec. No caller path enters a shell or tmux format.
        self.call(&[
            "new-window",
            "-t",
            "=observe:",
            "-n",
            &name,
            "-e",
            &format!(
                "SSH_AUTH_SOCK={}",
                std::env::var("SSH_AUTH_SOCK").unwrap_or_default()
            ),
            exe.to_str().ok_or(FAILED)?,
            "pane",
            &self.owner,
            &B64.encode(cwd),
        ])?;
        let result = self.snapshot(&id, 3000, 0);
        if let Ok(mut value) = result
            && value["status"] == "ready"
        {
            value["attach"] = json!(self.attach());
            return Ok(value);
        }
        let _ = self.call(&["kill-window", "-t", &self.target(&id)]);
        Err(
            "Bash did not reach its initial prompt. Check the terminal owner and executor installation.",
        )
    }
    fn send(&self, args: &[&str]) -> Result<()> {
        // tmux may borrow an attached client's flags for a command-line
        // send-keys. Give this write its own short-lived writable client;
        // never change the observer's read-only flags. No input is replayed.
        let mut command = vec![
            "-C", "attach-session", "-f", "ignore-size", "-E", "-t", "=observe", ";",
        ];
        command.extend_from_slice(args);
        command.extend_from_slice(&[";", "detach-client"]);
        self.call(&command).map(|_| ())
    }
    fn write(&self, w: Write) -> Result<Value> {
        let target = self.target(&w.terminal);
        let before = self.state(&target)?;
        let ready = before.starts_with("ready:");
        if w.command.is_some() && !ready {
            return Err(
                "Outer shell is not ready. Read the screen or send text/key to the foreground program.",
            );
        }
        self.call(&["select-window", "-t", &target])?;
        // Mark the shell before sending input. No output text or elapsed-time
        // heuristic can manufacture a successful exit.
        let editing = ready || before == "input";
        let enter =
            w.command.is_some() || matches!(w.key.as_deref(), Some("Enter" | "C-c" | "C-d"));
        if editing {
            self.call(&[
                "set-option",
                "-w",
                "-t",
                &target,
                "@mrc_status",
                if enter { "busy" } else { "input" },
            ])?;
        }
        if let Some(line) = w.command.as_ref().or(w.text.as_ref()) {
            // Hex bytes keep leading dashes, semicolons and tmux key names literal.
            let hex: Vec<_> = line.bytes().map(|b| format!("{b:02x}")).collect();
            let mut args = vec!["send-keys", "-H", "-t", &target];
            args.extend(hex.iter().map(String::as_str));
            self.send(&args)?;
        }
        if let Some(key) = w.key.as_deref().or(w.command.as_ref().map(|_| "Enter")) {
            self.send(&["send-keys", "-t", &target, key])?;
        }
        self.snapshot(
            &w.terminal,
            w.wait_ms
                .unwrap_or(if w.command.is_some() { 600 } else { 100 }),
            0,
        )
    }
    pub fn invoke(&self, input: Input) -> Result<Value> {
        match input {
            Input::Open(cwd) => self.open(cwd),
            Input::List => Ok(json!({"ok":true,"terminals":self.owned()?,"attach":self.attach()})),
            Input::Read(r) => self.snapshot(&r.terminal, r.wait_ms, r.scrollback),
            Input::Write(w) => self.write(w),
            Input::Close(id) => {
                let mut count = 0;
                let mut failed = false;
                for handle in self.owned()? {
                    if id != "all" && handle != id {
                        continue;
                    }
                    if self
                        .call(&["kill-window", "-t", &self.target(&handle)])
                        .is_ok()
                    {
                        count += 1
                    } else {
                        failed = true;
                    }
                }
                if failed {
                    return Err("Terminal cleanup unconfirmed. Check terminal_list.");
                }
                if count == 0 && id != "all" {
                    return Err("No such terminal in this Run");
                }
                Ok(json!({"ok":true,"closed":count}))
            }
        }
    }
}

fn decode(state: &str) -> (&'static str, Option<u8>) {
    if let Some(code) = state.strip_prefix("ready:") {
        ("ready", code.parse().ok())
    } else if state == "input" {
        ("input_pending", None)
    } else {
        ("running", None)
    }
}

fn owner_parts(owner: &str) -> Option<(u32, u64)> {
    let (pid, start) = owner.split_once(':')?;
    Some((pid.parse().ok()?, start.parse().ok()?))
}
fn alive(owner: &str) -> bool {
    if owner == "remote" {
        return true;
    }
    let Some((pid, ticks)) = owner_parts(owner) else {
        return false;
    };
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, tail)) = stat.rsplit_once(") ") else {
        return false;
    };
    !tail.starts_with("Z ")
        && tail.split_whitespace().nth(19).and_then(|v| v.parse().ok()) == Some(ticks)
}

// The pane leader shares the PTY lifetime. When a local Run vanishes, exiting
// the leader hangs up the terminal even if no Execute finalizer could be sent.
pub fn pane() -> i32 {
    let args: Vec<_> = std::env::args().skip(2).collect();
    let [owner, encoded] = args.as_slice() else {
        return 2;
    };
    let Some(cwd) = B64
        .decode(encoded)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
    else {
        return 2;
    };
    if !directory(&cwd) || !alive(owner) {
        return 1;
    }
    // Only the outer shell reports returning to its prompt. An SSH prompt,
    // a quiet command or matching text in the screen cannot complete it.
    let prompt = r#"__mrc_status=$?
if [[ -z ${__mrc_started-} ]]; then
    __mrc_status=
    __mrc_started=1
    export -n PROMPT_COMMAND
    set +H
    __mrc_tmux=$(type -P tmux)
fi
"$__mrc_tmux" set-option -w -t "$TMUX_PANE" @mrc_status "ready:$__mrc_status""#;
    let mut shell = Command::new("/bin/bash");
    shell
        .args(["--noprofile", "--norc", "-i"])
        .env("PROMPT_COMMAND", prompt)
        .env("PS1", "mrc \\w > ")
        .env("HISTFILE", "/dev/null")
        .env("INPUTRC", "/dev/null")
        .env("HISTCONTROL", "ignorespace")
        .current_dir(cwd);
    // A foreground job can own the terminal when the pane leader dies. The
    // kernel hangs up the foreground group. Also hang up our own Bash child
    // so it cannot survive as an orphan holding the slave PTY open.
    use std::os::unix::process::CommandExt;
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: only Linux process primitives, no allocation or locks after fork.
    unsafe {
        shell.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGHUP, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    let Ok(mut child) = shell.spawn() else {
        return 1;
    };
    if owner == "remote" {
        return child
            .wait()
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(1);
    }
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code().unwrap_or(1),
            Ok(None) if alive(owner) => sleep(Duration::from_millis(300)),
            _ => return 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "12345678123412341234123456789abc";
    fn request(input: Value) -> Request {
        serde_json::from_value(json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
           "operation":"terminal_write","input":input,"config":{"tmux":{"run_id":ID,"goal_id":ID,"owner":"remote"}}})).unwrap()
    }
    #[test]
    fn read_rejections_distinguish_the_wait_from_the_scrollback() {
        for (key, value) in [("wait_ms", 10001), ("scrollback", 501)] {
            let mut r = request(json!({"terminal":ID}));
            r.operation = "terminal_read".into();
            r.input[key] = json!(value);
            assert!(Input::parse(&r).err().unwrap().contains(key));
        }
    }
    #[test]
    fn scope_is_stable_and_handles_are_run_local() {
        let mut r = request(json!({}));
        let first = Session::bind(&r).unwrap();
        r.config["tmux"]["run_id"] = json!("a".repeat(32));
        let next = Session::bind(&r).unwrap();
        assert_eq!(first.attach(), next.attach());
        assert_ne!(first.target(ID), next.target(ID));
        r.config["tmux"]["goal_id"] = json!("b".repeat(32));
        assert_ne!(first.attach(), Session::bind(&r).unwrap().attach());
        r.config["tmux"]["goal_id"] = json!("not:a/target");
        assert!(Session::bind(&r).is_err());
        r.config = json!({});
        assert!(Session::bind(&r).is_err());
    }
    #[test]
    fn only_one_input_and_no_target_override() {
        for fields in [
            json!({"key":"Enter"}),
            json!({"text":"-- C-c ;"}),
            json!({"command":"printf 'λ'; false"}),
        ] {
            let mut r = request(fields);
            r.input["terminal"] = json!(ID);
            assert!(Input::parse(&r).is_ok());
        }
        for fields in [
            json!({"key":"Enter","text":"z"}),
            json!({"command":"x\ny"}),
            json!({"text":"a\u{1b}b"}),
            json!({"command":"echo 1","run_id":ID}),
            json!({"key":"unknown"}),
            json!({"command":"pwd","wait_ms":10001}),
        ] {
            let mut r = request(fields);
            r.input["terminal"] = json!(ID);
            assert!(Input::parse(&r).is_err());
        }
        assert!(Input::parse(&request(json!({"terminal":"=observe:0","text":"x"}))).is_err());
    }
    #[test]
    fn exit_status_is_never_guessed() {
        assert_eq!(decode("busy"), ("running", None));
        assert_eq!(decode("input"), ("input_pending", None));
        assert_eq!(decode("ready:"), ("ready", None));
        assert_eq!(decode("ready:130"), ("ready", Some(130)));
        assert_eq!(decode("ready:0"), ("ready", Some(0)));
        let ticks = std::fs::read_to_string("/proc/self/stat")
            .unwrap()
            .rsplit_once(") ")
            .unwrap()
            .1
            .split_whitespace()
            .nth(19)
            .unwrap()
            .to_string();
        assert!(alive(&format!("{}:{ticks}", std::process::id())));
        assert!(!alive(&format!("{}:0", std::process::id())));
    }
}
