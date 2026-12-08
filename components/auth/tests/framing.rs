use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Built Entry checks: only isolated directories and deliberately invalid requests.
use std::{io::Write, process::{Command, Stdio}, time::{Duration, Instant}};
use serde_json::json;
fn invoke(bytes: &[u8], keep_open: bool) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-auth")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(bytes).unwrap();
    if !keep_open { drop(input); }
    let start = Instant::now();
    loop {
        if child.try_wait().unwrap().is_some() { break; }
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill(); let _ = child.wait(); panic!("Entry waited for EOF");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}
#[test]
fn newline_starts_operation_without_eof_and_no_second_request_is_processed() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("auth");
    let mut bytes = serde_json::to_vec(&json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
        "operation":"status","input":{},"config":{"directory":directory}})).unwrap();
    bytes.extend_from_slice(b"\n{bad second request\n");
    let output = invoke(&bytes, true);
    assert!(output.status.success());
    assert_eq!(output.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["result"]["accounts"], json!([]));
    let product: mrc_discovery_protocol::interfaces::auth::MachineProduct =
        mrc_discovery_protocol::codec::decode(&output.stdout,
            mrc_discovery_protocol::interfaces::auth::MAX_RESPONSE_BYTES).unwrap();
    assert!(matches!(product.0.result,
        mrc_discovery_protocol::interfaces::auth::MachineResult::Status(_)));
    assert!(directory.is_dir());
}
#[test]
fn complete_malformed_and_old_requests_receive_rejections() {
    for bytes in [b"{broken\n".as_slice(), b"\n", b"{\"version\":1,\"account_id\":\"old\"}\n"] {
        let output = invoke(bytes, true);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(error_test::terminal(&output.stderr).unwrap()["code"], "invalid_request");
    }
}
#[test]
fn incomplete_empty_and_oversized_frames_are_session_failures() {
    for bytes in [Vec::new(), b"{}".to_vec(), vec![b' '; mrc_auth::input::MAX_REQUEST_BYTES + 1]] {
        let output = invoke(&bytes, false);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(error_test::terminal(&output.stderr).unwrap()["code"],"input_framing_failed");
    }
}
#[test]
fn exact_bound_is_a_complete_request_not_a_session_failure() {
    let mut bytes = vec![b' '; mrc_auth::input::MAX_REQUEST_BYTES];
    bytes[0] = b'{'; bytes[1] = b'}'; bytes.push(b'\n');
    let output = invoke(&bytes, true);
    assert_eq!(error_test::terminal(&output.stderr).unwrap()["code"], "invalid_request");
}
#[test]
fn invalid_requests_cannot_connect_observers_or_create_stores() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("observer");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let directory = temp.path().join("absent");
    for input in [json!({}), json!({"account_id":""}), json!({"account_id":42})] {
        let mut bytes = serde_json::to_vec(&json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
            "operation":"credentials","input":input,"config":{"directory":directory},
            "output_targets":[{"id":"observation","socket_path":socket,"select":{"kinds":["diagnostic"],"components":[]}}]})).unwrap(); bytes.push(b'\n');
        let output = invoke(&bytes, true);
        assert_eq!(output.status.code(), Some(2));
        assert!(!directory.exists());
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
}
#[test]
fn invalid_cli_has_no_machine_response() {
    for args in [vec![], vec!["credentials", "old", "--json"], vec!["invoke", "--stream"],
        vec!["invoke", "--directory", "/tmp"], vec!["invoke", "--observation-socket-path", "/tmp/observer"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_mrc-auth")).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn rejected_requests_do_not_admit_correlation() {
    for id in [json!("correlation"), json!(""), json!(42)] {
        let mut bytes = serde_json::to_vec(&json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
            "operation":"check","input":{},"config":{},"request_id":id})).unwrap();
        bytes.push(b'\n');
        let output = invoke(&bytes, true);
        assert_eq!(output.status.code(), Some(2));
        let response: serde_json::Value = error_test::terminal(&output.stderr).unwrap();
        assert_eq!(response["outcome"], "rejected");
        assert!(response.get("request_id").is_none());
    }
}
#[test]
fn unusable_stdout_is_delivery_failure() {
    // /dev/full deterministically rejects writes, unlike a pipe whose reader can
    // briefly be inherited by concurrently spawning test children.
    let write = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-auth")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::from(write)).stderr(Stdio::piped()).spawn().unwrap();
    let temp=tempfile::tempdir().unwrap();
    let mut bytes=serde_json::to_vec(&json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"status","input":{},"config":{"directory":temp.path()}})).unwrap();bytes.push(b'\n');
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(error_test::terminal(&output.stderr).unwrap()["code"],"output_delivery_failed");
}

#[test]
fn duplicate_keys_are_rejected_before_storage_effects() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("absent");
    let base = format!("{{\"protocol\":\"mrc-component\",\"version\":1,\"operation\":\"status\",\"input\":{{}},\"config\":{{\"directory\":{}}}}}\n",
        serde_json::to_string(&directory).unwrap());
    for bytes in [
        base.replace(r#""protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc""#, r#""protocol":"unsupported","protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc""#),
        base.replace(r#""input":{}"#, r#""input":{"nested":[{"x":1,"\u0078":2}]}"#),
        base.replace(r#""directory":""#, r#""directory":"ignored","directory":""#),
    ] {
        let output = invoke(bytes.as_bytes(), true);
        assert_eq!(output.status.code(),Some(2));
        let response: serde_json::Value = error_test::terminal(&output.stderr).unwrap();
        assert_eq!(response["code"], "invalid_request");
        assert!(!directory.exists());
    }
}

#[test]
fn malformed_storage_is_rejected_without_hanging_entry_or_shutdown() {
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
    for name in ["credentials.json", "store.lock", "invalid_host"] {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        if name == "invalid_host" {
            let path = temp.path().join("credentials.json");
            std::fs::write(&path, br#"{"version":1,"host_id":"invalid","accounts":[]}"#).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        } else {
            let path = std::ffi::CString::new(temp.path().join(name).as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        }
        let mut bytes = serde_json::to_vec(&json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
            "operation":"status","input":{},"config":{"directory":temp.path()}})).unwrap();
        bytes.push(b'\n');
        let output = invoke(&bytes, true);
        assert_eq!(output.status.code(),Some(1));
        let response: serde_json::Value = error_test::terminal(&output.stderr).unwrap();
        assert_eq!(response["code"], "invalid_storage");
    }
}
