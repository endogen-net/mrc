use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// One narrow terminal check. Protocol and adapter completion live in core tests.
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[tokio::test]
async fn hidden_paste_and_cancellation_restore_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let (mut master_fd, mut slave_fd) = (-1, -1);
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        },
        0,
        "PTY creation failed"
    );
    let mut master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    assert_eq!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        0
    );
    let mut original = unsafe { std::mem::zeroed::<libc::termios>() };
    assert_eq!(
        unsafe { libc::tcgetattr(slave.as_raw_fd(), &mut original) },
        0
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-auth"))
        .arg("login")
        .arg("--directory")
        .arg(temp.path())
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave.try_clone().unwrap()))
        .spawn()
        .expect("CLI launch failed");
    // Always clean up the child; never print captured interaction material on failure.
    let result: Result<(), &'static str> = async {
        let start = Instant::now();
        let mut transcript = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            if let Ok(n) = master.read(&mut chunk) {
                transcript.extend_from_slice(&chunk[..n]);
            }
            if String::from_utf8_lossy(&transcript).contains("Paste is hidden.") {
                break;
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err("CLI prompt timed out; transcript withheld");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut hidden = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(slave.as_raw_fd(), &mut hidden) } != 0
            || hidden.c_lflag & libc::ECHO != 0
        {
            return Err("paste echo was not disabled");
        }
        // Partial synthetic paste must stay hidden and be flushed on cancellation.
        master
            .write_all(b"SYNTHETIC-PRIVATE-PASTE")
            .map_err(|_| "paste failed; value withheld")?;
        if unsafe { libc::kill(child.id() as i32, libc::SIGINT) } != 0 {
            return Err("cancel signal failed");
        }
        loop {
            if let Ok(n) = master.read(&mut chunk) {
                transcript.extend_from_slice(&chunk[..n]);
            }
            if let Some(status) = child.try_wait().map_err(|_| "child status unavailable")? {
                if status.code() != Some(1) {
                    return Err("unexpected cancellation exit; transcript withheld");
                }
                break;
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err("cancellation timed out; transcript withheld");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for _ in 0..4 {
            if let Ok(n) = master.read(&mut chunk) {
                transcript.extend_from_slice(&chunk[..n]);
            }
        }
        if String::from_utf8_lossy(&transcript).contains("SYNTHETIC-PRIVATE-PASTE") {
            return Err("paste was echoed; transcript withheld");
        }
        let mut restored = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(slave.as_raw_fd(), &mut restored) } != 0
            || restored.c_lflag != original.c_lflag
        {
            return Err("terminal flags were not restored");
        }
        let bytes = std::fs::read(temp.path().join("credentials.json"))
            .map_err(|_| "host persistence unavailable")?;
        let state: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "store invalid; content withheld")?;
        if !state["accounts"]
            .as_array()
            .is_some_and(|accounts| accounts.is_empty())
        {
            return Err("cancellation created an account");
        }
        Ok(())
    }
    .await;
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        result.is_ok(),
        "{}",
        result.err().unwrap_or("terminal test failed")
    );
}

fn synthetic_store(directory: &std::path::Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let id = "550e8400-e29b-41d4-a716-446655440000";
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let state = serde_json::json!({
        "version": 1, "host_id": "urn:uuid:550e8400-e29b-41d4-a716-446655440001",
        "accounts": [{"id": id, "revision": 1, "client_id": "oaiapp_test",
        "subject": "test-subject", "issuer": "https://auth.openai.com", "email": null,
        "refresh_pending": false, "tokens": {
            "access_token": "synthetic-access", "refresh_token": "synthetic-refresh",
            "id_token": "synthetic-id", "received_at": now, "expires_at": now + 3600,
            "earliest_refresh_at": null,
            "scopes": ["resource.invoke", "chatgpt.tokens.use.direct"]
        }}]
    });
    let file = directory.join("credentials.json");
    std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
    id.to_owned()
}
fn wire(directory: Option<&std::path::Path>, socket: Option<&std::path::Path>, operation: &str, account: Option<&str>) -> Vec<u8> {
    let mut value = serde_json::json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc", "version":1,
        "operation":operation, "input":{}, "config":{}});
    if let Some(account) = account { value["input"]["account_id"] = account.into(); }
    if let Some(directory) = directory { value["config"]["directory"] = directory.to_str().unwrap().into(); }
    if let Some(socket) = socket { value["output_targets"] = serde_json::json!([{"id":"auth","socket_path":socket.to_str().unwrap(),"select":{"kinds":["diagnostic"],"components":["mrc-auth"]}}]); }
    let mut bytes = serde_json::to_vec(&value).unwrap(); bytes.push(b'\n'); bytes
}
fn machine_output(mut command: Command, bytes: &[u8]) -> std::process::Output {
    let mut child = command.arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}
fn cli(directory: &std::path::Path, args: &[&str]) -> std::process::Output {
    if args[0] == "credentials" {
        return machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")), &wire(Some(directory), None, "credentials", Some(args[1])));
    }
    Command::new(env!("CARGO_BIN_EXE_mrc-auth")).args(args).arg("--directory").arg(directory).output().unwrap()
}
fn response(output: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).expect("invalid machine response; output withheld")
}
fn error(output: &std::process::Output) -> serde_json::Value {
    assert!(output.stdout.is_empty());
    let value:serde_json::Value=error_test::terminal(&output.stderr).unwrap();
    assert_eq!(value["protocol"],"mrc-message");
    assert_eq!(value["component"],"mrc-auth");
    value
}
#[test]
fn pending_refresh_uses_unexpired_access_but_never_replays_after_expiry() {
    let temp = tempfile::tempdir().unwrap();
    let id = synthetic_store(temp.path());
    let file = temp.path().join("credentials.json");
    let mut state: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    state["accounts"][0]["refresh_pending"] = true.into();
    std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    let before = std::fs::read(&file).unwrap();
    for operation in ["check", "credentials"] {
        let output = machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")), &wire(Some(temp.path()), None, operation, Some(&id)));
        assert!(output.status.success(), "unexpired access rejected; output withheld");
        let product = response(&output);
        assert_eq!(product["result"]["account_id"], id);
        if operation == "check" { assert_eq!(product["result"]["usable"], true); }
        else { assert_eq!(product["result"]["access_token"], "synthetic-access"); }
        assert!(output.stderr.is_empty());
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    state["accounts"][0]["tokens"]["received_at"] = (now - 100).into();
    state["accounts"][0]["tokens"]["expires_at"] = (now - 1).into();
    std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    let expired = std::fs::read(&file).unwrap();
    for operation in ["check", "credentials"] {
        let output = machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")), &wire(Some(temp.path()), None, operation, Some(&id)));
        assert_eq!(output.status.code(), Some(1));
        let record = error(&output);
        assert_eq!(record["code"], "refresh_uncertain");
        assert_eq!(record["settlement"], "uncertain");
        assert_eq!(std::fs::read(&file).unwrap(), expired);
    }
}

#[test]
fn credentials_private_json_success_and_login_required() {
    let temp = tempfile::tempdir().unwrap();
    let id = synthetic_store(temp.path());
    let before = std::fs::read(temp.path().join("credentials.json")).unwrap();
    let output = cli(temp.path(), &["credentials", &id, "--json"]);
    assert!(
        output.status.success(),
        "credential command failed; output withheld"
    );
    let envelope = response(&output);
    assert!(envelope.get("status").is_none());
    let value = &envelope["result"];
    assert!(
        value["account_id"] == id
            && value["access_token"] == "synthetic-access"
            && value["expires_at"].is_u64()
    );
    assert_eq!(value.as_object().unwrap().len(), 3);
    assert!(output.stderr.is_empty());
    assert!(std::fs::read(temp.path().join("credentials.json")).unwrap() == before);
    let mut state: serde_json::Value = serde_json::from_slice(&before).unwrap();
    state["accounts"][0]["tokens"] = serde_json::Value::Null;
    std::fs::write(
        temp.path().join("credentials.json"),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
    let output = cli(temp.path(), &["credentials", &id, "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(error(&output)["code"] == "login_required");
    let output = cli(temp.path(), &["credentials", "missing", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(error(&output)["code"] == "account_not_found");
}
#[test]
fn malformed_store_fails_without_repair_or_secret_output() {
    let temp = tempfile::tempdir().unwrap();
    let id = synthetic_store(temp.path());
    let file = temp.path().join("credentials.json");
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    for (field, bad) in [
        ("access_token", serde_json::json!("")),
        ("refresh_token", serde_json::json!("")),
        ("id_token", serde_json::json!("")),
        ("access_token", serde_json::json!("bad token")),
        ("expires_at", serde_json::json!(0)),
        ("earliest_refresh_at", serde_json::json!(u64::MAX)),
        ("scopes", serde_json::json!(["bad scope"])),
    ] {
        let mut state = original.clone();
        state["accounts"][0]["tokens"][field] = bad;
        let bytes = serde_json::to_vec(&state).unwrap();
        std::fs::write(&file, &bytes).unwrap();
        let output = cli(temp.path(), &["credentials", &id, "--json"]);
        assert_eq!(output.status.code(), Some(1));
        assert!(error(&output)["code"] == "invalid_storage");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("synthetic"));
        assert!(std::fs::read(&file).unwrap() == bytes);
        assert!(!cli(temp.path(), &["check", &id]).status.success());
    }
}
#[test]
fn explicit_invalid_config_is_not_replaced_by_home_fallback() {
    let temp = tempfile::tempdir().unwrap();
    for invalid in ["relative/path", ""] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mrc-auth"));
        command.env("XDG_CONFIG_HOME", invalid).env("HOME", temp.path());
        let output = machine_output(command, &wire(None, None, "credentials", Some("missing")));
        assert_eq!(output.status.code(), Some(2));
        assert!(error(&output)["code"] == "invalid_request");
        assert!(!temp.path().join(".config").exists());
    }
}
#[test]
fn credentials_reject_terminal_and_obsolete_cli() {
    let temp = tempfile::tempdir().unwrap();
    let id = synthetic_store(temp.path());
    assert!(!Command::new(env!("CARGO_BIN_EXE_mrc-auth")).args(["credentials", &id]).output().unwrap().status.success());
    let (mut master, mut slave) = (-1, -1);
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        },
        0
    );
    let _master = unsafe { File::from_raw_fd(master) };
    let slave = unsafe { File::from_raw_fd(slave) };
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-auth")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::from(slave)).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(&wire(Some(temp.path()), None, "credentials", Some(&id))).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(error(&output)["code"],"unsafe_output");
}
#[test]
fn logout_partial_outcome_exits_nonzero_and_keeps_registration() {
    let temp = tempfile::tempdir().unwrap();
    let id = synthetic_store(temp.path());
    let file = temp.path().join("credentials.json");
    let mut state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    // No session to revoke: exercises the unconfirmed CLI outcome without network access.
    state["accounts"][0]["tokens"] = serde_json::Value::Null;
    std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    let output = cli(temp.path(), &["logout", &id]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("NOT confirmed"));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert!(saved["accounts"][0]["tokens"].is_null());
    assert!(saved["accounts"][0]["id"] == id);
}

// Real executable + real Unix listener: no calls into auth/observation internals.
mod observation_acceptance {
    use super::*;
    use fs2::FileExt;
    use mrc_discovery_protocol::output::Record;
    use std::{
        io::{BufRead, BufReader},
        os::unix::{fs::OpenOptionsExt, net::UnixListener},
        path::Path,
        process::{Child, Output},
    };

    struct Invocation(Option<Child>);
    impl Invocation {
        fn finish(mut self) -> Output {
            let start = Instant::now();
            while self.0.as_mut().unwrap().try_wait().unwrap().is_none() {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "CLI exit timed out; output withheld"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            self.0.take().unwrap().wait_with_output().unwrap()
        }
    }
    impl Drop for Invocation {
        fn drop(&mut self) {
            if let Some(child) = &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    fn spawn(directory: &Path, socket: Option<&Path>, args: &[&str]) -> Invocation {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mrc-auth"));
        if matches!(args[0], "credentials" | "status" | "check" | "logout") {
            let mut child = command.arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(&wire(Some(directory), socket, args[0], args.get(1).copied())).unwrap();
            Invocation(Some(child))
        } else {
            Invocation(Some(command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()))
        }
    }
    fn listener(socket: &Path) -> UnixListener {
        let listener = UnixListener::bind(socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        listener
    }
    fn accept(listener: &UnixListener) -> std::os::unix::net::UnixStream {
        let start = Instant::now();
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_millis(150)))
                        .unwrap();
                    return stream;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        start.elapsed() < Duration::from_secs(3),
                        "observation accept timed out"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => panic!("observation accept failed; details withheld"),
            }
        }
    }
    fn message(reader: &mut BufReader<std::os::unix::net::UnixStream>) -> String {
        let mut line = Vec::new();
        assert!(
            reader.read_until(b'\n', &mut line).is_ok(),
            "observation line unavailable; contents withheld"
        );
        assert!(line.last() == Some(&b'\n') && line.iter().filter(|&&b| b == b'\n').count() == 1);
        assert!(std::str::from_utf8(&line).is_ok());
        let connected: Record =
            serde_json::from_slice(&line).expect("invalid observation shape; contents withheld");
        assert!(
            connected.version == 1
                && connected.kind == mrc_discovery_protocol::output::Kind::Diagnostic
                && connected.component == "mrc-auth"
        );
        let id =
            uuid::Uuid::parse_str(&connected.instance_id).expect("invalid invocation identity");
        assert!(id.get_version_num() == 4);
        // Exact fields: no paths, account IDs, credentials or request payloads.
        let value: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 9);
        connected.instance_id
    }
    fn locked_store(directory: &Path) -> File {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(directory.join("store.lock"))
            .unwrap();
        file.lock_exclusive().unwrap();
        file
    }
    fn assert_no_connection(listener: &UnixListener) {
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
    }

    #[test]
    fn connected_identity_held_until_completion_and_closed_on_success_and_failure() {
        let temp = tempfile::tempdir().unwrap();
        let socket = temp.path().join("observer.sock");
        let listener = listener(&socket);
        let account = synthetic_store(temp.path());
        let mut previous = None;
        for success in [true, false] {
            let lock = locked_store(temp.path());
            let selected = if success { &account } else { "missing" };
            let child = spawn(
                temp.path(),
                Some(&socket),
                &["credentials", selected, "--json"],
            );
            let mut reader = BufReader::new(accept(&listener));
            let identity = message(&mut reader);
            assert!(
                previous.as_ref() != Some(&identity),
                "invocation identity reused"
            );
            previous = Some(identity);
            let mut byte = [0];
            assert!(
                matches!(reader.read(&mut byte), Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)),
                "connection not held or extra observation bytes"
            );
            FileExt::unlock(&lock).unwrap();
            let output = child.finish();
assert_eq!(output.status.success(),success);
            let mut finished = String::new();
            reader.read_line(&mut finished).unwrap();
            assert!(!finished.is_empty());
            assert_eq!(
                reader.read(&mut byte).unwrap(),
                0,
                "connection not closed or extra messages"
            );
            if success {
                assert!(response(&output)["result"]["access_token"] == "synthetic-access");
                assert!(output.stderr.is_empty());
            } else {
                assert!(error(&output)["code"] == "account_not_found");
            }
            assert_no_connection(&listener);
        }
    }

    #[test]
    fn omission_help_and_version_have_no_observation_or_discovery_effects() {
        let temp = tempfile::tempdir().unwrap();
        let socket = temp.path().join("observer.sock");
        let listener = listener(&socket);
        let absent = temp.path().join("absent-auth");
        for args in [&["--help"][..], &["--version"], &["login", "--help"]] {
            let output = spawn(&absent, Some(&socket), args).finish();
            assert!(output.status.success());
            assert!(!absent.exists());
            assert_no_connection(&listener);
        }
        let output = spawn(&absent, Some(Path::new("relative-invalid")), &["--help"]).finish();
        assert!(output.status.success());
        assert!(!absent.exists());
        let output = spawn(temp.path(), None, &["status"]).finish();
        assert!(output.status.success());
        assert_no_connection(&listener);
        // The option is generated by clap's same runtime definition, not a second map.
        let help = spawn(&absent, None, &["--help"]).finish();
        assert!(String::from_utf8_lossy(&help.stdout).contains("invoke"));
    }

    #[test]
    fn unavailable_observer_preserves_private_stdout_and_domain_diagnostics() {
        let temp = tempfile::tempdir().unwrap();
        let account = synthetic_store(temp.path());
        let before = std::fs::read(temp.path().join("credentials.json")).unwrap();
        let absent = temp.path().join("PRIVATE-OBSERVER-PATH");
        // Both absence and a non-socket target are syntactically valid observer failures.
        for socket in [&absent, &temp.path().join("credentials.json")] {
            for selected in [&account, "missing"] {
                let baseline =
                    spawn(temp.path(), None, &["credentials", selected, "--json"]).finish();
                let output = spawn(
                    temp.path(),
                    Some(socket),
                    &["credentials", selected, "--json"],
                )
                .finish();
                assert!(output.status.code() == baseline.status.code());
                assert!(
                    output.stdout == baseline.stdout,
                    "credential stdout changed; withheld"
                );
                if selected == &account {assert!(output.stderr.is_empty());}
                else {assert_eq!(error(&output)["code"],error(&baseline)["code"]);}

            }
        }
        assert!(std::fs::read(temp.path().join("credentials.json")).unwrap() == before);
        assert!(!absent.exists());
    }

    #[test]
    fn disconnected_observer_does_not_change_auth_result_or_reconnect() {
        let temp = tempfile::tempdir().unwrap();
        let account = synthetic_store(temp.path());
        let socket = temp.path().join("observer.sock");
        let listener = listener(&socket);
        let lock = locked_store(temp.path());
        let child = spawn(
            temp.path(),
            Some(&socket),
            &["credentials", &account, "--json"],
        );
        let mut reader = BufReader::new(accept(&listener));
        message(&mut reader);
        drop(reader);
        FileExt::unlock(&lock).unwrap();
        let output = child.finish();
        assert!(
            output.status.success(),
            "observer disconnection changed auth outcome; withheld"
        );
        assert!(response(&output)["result"]["access_token"] == "synthetic-access");
        assert!(output.stderr.is_empty());
        assert_no_connection(&listener);
    }

    #[test]
    fn invalid_configuration_is_redacted_and_precedes_storage_and_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let account = synthetic_store(temp.path());
        let file = temp.path().join("credentials.json");
        let before = std::fs::read(&file).unwrap();
        let invalid = ["", "PRIVATE-relative-path", "/PRIVATE\0socket"];
        for path in invalid {
            let absent = temp.path().join("must-not-create");
            for directory in [temp.path(), absent.as_path()] {
                let mut value: serde_json::Value = serde_json::from_slice(&wire(Some(directory), None, "credentials", Some(&account))).unwrap();
                select_output(&mut value,"observation",&(path),&["diagnostic"]);
                let mut bytes = serde_json::to_vec(&value).unwrap(); bytes.push(b'\n');
                let output = machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")), &bytes);
                assert_eq!(output.status.code(), Some(2));
                assert!(error(&output)["code"] == "invalid_request");
                assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE"));
                assert!(!String::from_utf8_lossy(&output.stderr).contains("synthetic"));
                assert!(output.stdout.is_empty());
                assert!(!absent.exists());
                assert!(std::fs::read(&file).unwrap() == before);
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn saturated_observer_does_not_block_auth() {
        let temp = tempfile::tempdir().unwrap();
        let account = synthetic_store(temp.path());
        let socket = temp.path().join("observer.sock");
        let listener = listener(&socket);
        // Reduce pending-connection capacity; retain queued peers without accepting.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let mut queued = Vec::new();
        let mut saturated = false;
        for _ in 0..8 {
            match tokio::time::timeout(
                Duration::from_millis(150),
                tokio::net::UnixStream::connect(&socket),
            )
            .await
            {
                Ok(Ok(stream)) => queued.push(stream),
                _ => {
                    saturated = true;
                    break;
                }
            }
        }
        assert!(saturated, "listener backlog did not saturate");
        let start = Instant::now();
        let output = spawn(
            temp.path(),
            Some(&socket),
            &["credentials", &account, "--json"],
        )
        .finish();
        // Allow process-launch/scheduler margin; connect/write itself is capped at 100ms.
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "observer delayed auth"
        );
        assert!(
            output.status.success(),
            "saturated observer changed auth result; withheld"
        );
        assert!(response(&output)["result"]["access_token"] == "synthetic-access");
        assert!(output.stderr.is_empty());
    }
    #[test]
    fn signal_cancels_and_joins_locked_machine_work() {
        let temp = tempfile::tempdir().unwrap();
        let account = synthetic_store(temp.path());
        let socket = temp.path().join("observer.sock");
        let listener = listener(&socket);
        let lock = locked_store(temp.path());
        let child = spawn(temp.path(), Some(&socket), &["credentials", &account]);
        let mut reader = BufReader::new(accept(&listener));
        message(&mut reader);
        let mut started = String::new();
        reader.read_line(&mut started).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&started).unwrap()["values"][""]["event"], "started");
        assert_eq!(unsafe { libc::kill(child.0.as_ref().unwrap().id() as i32, libc::SIGTERM) }, 0);
        let output = child.finish();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(error(&output)["outcome"], "cancelled");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("synthetic-access"));
        FileExt::unlock(&lock).unwrap();
        let subsequent = spawn(temp.path(), None, &["credentials", &account]).finish();
        assert!(response(&subsequent).get("status").is_none());
    }

}

#[test]
fn machine_check_and_logout_deliver_single_frames_without_credentials() {
    let temp = tempfile::tempdir().unwrap();
    let account = synthetic_store(temp.path());
    let output = machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")),
        &wire(Some(temp.path()), None, "check", Some(&account)));
    assert!(output.status.success());
    assert_eq!(response(&output)["result"]["usable"], true);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("synthetic-access"));
    let file = temp.path().join("credentials.json");
    let mut state: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    state["accounts"][0]["tokens"] = serde_json::Value::Null;
    std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    let output = machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")),
        &wire(Some(temp.path()), None, "logout", Some(&account)));
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(error(&output)["facts"]["local_tokens_cleared"], true);
    assert_eq!(error(&output)["facts"]["remote_revocation_confirmed"], false);
    assert_eq!(error(&output)["outcome"], "failed");
    assert_eq!(error(&output)["settlement"], "uncertain");
}

#[test]
fn profile_rename_protocol_preserves_credentials_and_uuid() {
    let temp = tempfile::tempdir().unwrap();
    let id = synthetic_store(temp.path());
    let file = temp.path().join("credentials.json");
    let before: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    for name in [serde_json::json!("Work"), serde_json::Value::Null] {
        let mut request: serde_json::Value = serde_json::from_slice(&wire(Some(temp.path()), None, "rename", Some(&id))).unwrap();
        request["input"]["name"] = name.clone();
        let mut bytes = serde_json::to_vec(&request).unwrap(); bytes.push(b'\n');
        let output = machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")), &bytes);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let product = response(&output);
        assert_eq!(product["result"]["account_id"], id);
        assert_eq!(product["result"]["name"], name);
        let after: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(after["accounts"][0]["tokens"], before["accounts"][0]["tokens"]);
        let status = machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")), &wire(Some(temp.path()), None, "status", None));
        assert_eq!(response(&status)["result"]["accounts"][0]["name"], name);
        let terminal_status = cli(temp.path(), &["status"]);
        let terminal_status: serde_json::Value = serde_json::from_slice(&terminal_status.stdout).unwrap();
        assert!(terminal_status[0].get("name").is_none());
        let credentials = machine_output(Command::new(env!("CARGO_BIN_EXE_mrc-auth")), &wire(Some(temp.path()), None, "credentials", Some(&id)));
        assert!(credentials.status.success());
        assert!(response(&credentials)["result"].get("name").is_none());
    }
    let discovery = Command::new(env!("CARGO_BIN_EXE_mrc-auth")).args(["describe", "--json"]).output().unwrap();
    assert!(discovery.status.success());
    let discovery: serde_json::Value = serde_json::from_slice(&discovery.stdout).unwrap();
    assert!(discovery["contracts"].as_array().unwrap().iter().any(|c| c["id"] == "rename"));
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}
