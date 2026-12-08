use protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::Value;
use std::{
    io::Write,
    process::{Command, Stdio},
};
fn child() -> std::process::Child {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mrc-turn"));
    c.arg("invoke");
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}
#[test]
fn structured_failure_redacts_input_and_returns_one_outcome() {
    let mut c = child();
    c.stdin
        .take()
        .unwrap()
        .write_all(b"{\"secret\":\"must-not-leak\"}\n")
        .unwrap();
    let out = c.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8(out.stderr.clone()).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert!(!text.contains("must-not-leak"));
    assert!(
        !String::from_utf8(out.stderr)
            .unwrap()
            .contains("must-not-leak")
    );
    let v: Value = error_test::terminal(text.as_bytes()).unwrap();
    let out = &v;
    assert_eq!(out["version"], 2);
    assert_eq!(out["outcome"], "rejected");
    assert_eq!(out["code"], "input_invalid");
    assert!(out["continuation"].is_null());
}
#[test]
fn signal_cancellation_while_waiting_for_input_is_explicit() {
    let mut c = child();
    // Synchronize on installed signal handlers via Linux's process status rather than sleep.
    let ready = std::time::Instant::now();
    loop {
        let status = std::fs::read_to_string(format!("/proc/{}/status", c.id())).unwrap();
        let mask = u64::from_str_radix(
            status
                .lines()
                .find_map(|l| l.strip_prefix("SigCgt:\t"))
                .unwrap()
                .trim(),
            16,
        )
        .unwrap();
        if mask & (1 << 14) != 0 {
            break;
        }
        assert!(ready.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(c.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    let stdin = c.stdin.take().unwrap();
    let out = c.wait_with_output().unwrap();
    drop(stdin);
    assert_eq!(out.status.code(), Some(1));
    let v: Value = error_test::terminal(&out.stderr).unwrap();
    assert_eq!(v["outcome"], "cancelled");
}
#[test]
fn credentials_are_required_validated_and_never_echoed() {
    for credentials in [
        serde_json::json!(null),
        serde_json::json!({"access_token":"fixture-secret","expires_at":1}),
        serde_json::json!({"access_token":"fixture-secret\n","expires_at":9999999999u64}),
        serde_json::json!({"access_token":"fixture-secret","expires_at":9999999999u64,"refresh_token":"forbidden"}),
    ] {
        let mut input = serde_json::json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"turn","input":{"context":[{"type":"message","message":{"role":"user","content":"hello"}}]},"config":{"settings":{"model":"fixture","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"}}});
        if !credentials.is_null() {
            input["config"]["credentials"] = credentials;
        }
        let mut c = child();
        c.stdin
            .take()
            .unwrap()
            .write_all(&[serde_json::to_vec(&input).unwrap(), vec![b'\n']].concat())
            .unwrap();
        let out = c.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture-secret"));
        assert!(!String::from_utf8_lossy(&out.stderr).contains("fixture-secret"));
        let v: Value = error_test::terminal(&out.stderr).unwrap();
        assert!(matches!(
            v["code"].as_str(),
            Some("input_invalid" | "credentials_invalid")
        ));
        assert!(v.get("settlement").is_none());
    }
    let out = Command::new(env!("CARGO_BIN_EXE_mrc-turn"))
        .args(["--auth-binary", "/missing"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

fn settle_before_eof(mut child: std::process::Child, bytes: &[u8]) -> std::process::Output {
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(bytes).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("newline-framed invoke waited for EOF");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    drop(stdin);
    output
}
#[test]
fn complete_frame_rejects_without_waiting_for_eof_and_omits_unadmitted_ids() {
    for id in [
        serde_json::json!("correlation"),
        serde_json::json!("é".repeat(128)),
        serde_json::json!("é".repeat(129)),
        serde_json::json!(null),
    ] {
        let mut frame = serde_json::to_vec(&serde_json::json!({"request_id":id})).unwrap();
        frame.push(b'\n');
        let out = settle_before_eof(child(), &frame);
        let v: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(v["outcome"], "rejected");
        assert!(v.get("request_id").is_none());
    }
    // Only the first request is processed; invoke is not a stream session.
    let out = settle_before_eof(child(), b"{broken}\n{}\n");
    assert_eq!(error_test::headers(&out.stderr).iter().filter(|r|r["disposition"]=="terminal").count(),1);
}
#[test]
fn incomplete_and_oversized_frames_are_rejected() {
    for (bytes, error) in [
        (Vec::new(), "input_incomplete"),
        (b"{}".to_vec(), "input_incomplete"),
        (vec![b'x'; 16_777_217], "input_limit"),
        (vec![b'x'; 16_777_218], "input_limit"),
    ] {
        let mut child = child();
        child.stdin.take().unwrap().write_all(&bytes).unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains(error));
    }
    let oversized = settle_before_eof(child(), &vec![b'x'; 16_777_218]);
    assert!(oversized.stdout.is_empty());
    assert!(String::from_utf8_lossy(&oversized.stderr).contains("input_limit"));
    // The bound excludes the delimiter: a complete maximum-size frame is decoded.
    let mut bytes = vec![b' '; 16_777_216];
    bytes[0] = b'{';
    bytes[1] = b'}';
    bytes.push(b'\n');
    let out = settle_before_eof(child(), &bytes);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let record: Value = error_test::terminal(&out.stderr).unwrap();
    assert_eq!(record["code"], "input_invalid");
}
#[test]
fn operational_mode_is_explicit_and_has_no_legacy_options() {
    for args in [
        vec![],
        vec!["invoke", "--stream"],
        vec!["invoke", "--observation-socket-path", "/observer"],
        vec!["--observation-socket-path", "/observer"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_mrc-turn"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn old_request_envelope_is_rejected_not_translated() {
    let old = serde_json::json!({"version":1,"credentials":{"access_token":"fixture-secret","expires_at":9999999999u64},"request":{"version":1,"context":[{"type":"message","message":{"role":"user","content":"hello"}}],"settings":{"model":"fixture","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"},"tools":[]}});
    let mut frame = serde_json::to_vec(&old).unwrap();
    frame.push(b'\n');
    let out = settle_before_eof(child(), &frame);
    let outcome: Value = error_test::terminal(&out.stderr).unwrap();
    assert_eq!(outcome["code"], "input_invalid");
    assert!(outcome.get("settlement").is_none());
}

#[test]
fn rejection_does_not_require_a_stdout_product() {
    let mut c = child();
    drop(c.stdout.take());
    let out = settle_before_eof(c, b"{}\n");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"], "input_invalid");
}
