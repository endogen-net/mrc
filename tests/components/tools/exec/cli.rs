use mrc_discovery_protocol as error_test_wire;
#[path="../../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
fn excerpt(v: &Value, stream: &str) -> Vec<u8> {
    let e = &v["result"][stream]["excerpt"];
    match e["encoding"].as_str().unwrap() {
        "utf-8" => e["data"].as_str().unwrap().as_bytes().to_vec(),
        "base64" => STANDARD.decode(e["data"].as_str().unwrap()).unwrap(),
        other => panic!("unexpected encoding: {other}"),
    }
}
fn spawn(request: Value) -> std::process::Child {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(format!("{request}\n").as_bytes())
        .unwrap();
    c
}
fn request(command: &str, cwd: &str, timeout: u64, limit: usize) -> Value {
    json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"request_id":"one","operation":"exec","config":{},"input":{"command":command,"cwd":cwd,"timeout_seconds":timeout,"max_output_bytes":limit}})
}
#[test]
fn discovery_and_command_output_are_separate() {
    let output = spawn(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"describe_tools","input":{},"config":{}})).wait_with_output().unwrap();
    let d: Value = serde_json::from_slice(&output.stdout).unwrap();
    let d = &d["result"]["tools"][0];
    assert_eq!(d["name"], "exec");
    let o = spawn(request(
        "printf hello; printf diagnostic >&2; exit 7",
        "/tmp",
        2,
        100,
    ))
    .wait_with_output()
    .unwrap();
    assert!(o.status.success());
    let reports=error_test::headers(&o.stderr);assert_eq!(reports.len(),1);assert_eq!(reports[0]["disposition"],"observation");assert!(reports[0].get("outcome").is_none());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v.get("status").is_none());
    assert_eq!(v["result"]["exit_code"], 7);
    assert_eq!(excerpt(&v, "stdout"), b"hello");
    assert_eq!(excerpt(&v, "stderr"), b"diagnostic");
    assert_eq!(v["result"]["command_success"], false);
}
#[test]
fn rejected_inputs_name_the_field_without_echoing_arguments() {
    for (field, bad) in [
        ("max_output_bytes", None),
        ("max_output_bytes", Some(json!(0))),
        ("timeout_seconds", Some(json!("private"))),
        ("cwd", Some(json!("relative"))),
    ] {
        let mut r = request("private", "/", 0, 100);
        if let Some(value) = bad { r["input"][field] = value; }
        else { r["input"].as_object_mut().unwrap().remove(field); }
        let out = spawn(r).wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["request_id"], "one");
        assert_eq!(v["result"]["error"]["code"], "invalid_arguments");
        let text = v["result"]["error"]["message"].as_str().unwrap();
        assert!(text.contains(field) && !text.contains("private"));
        if field == "max_output_bytes" { assert!(text.contains("1048576")); }
    }
}

#[test]
fn malformed_arguments_and_output_bounds() {
    let o = spawn(request("pwd", "relative", 2, 100))
        .wait_with_output()
        .unwrap();
    assert_eq!(o.status.code(),Some(2));
    let rejection: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(rejection["result"]["result_complete"], false);
    assert_eq!(rejection["result"]["error"]["code"], "invalid_arguments");
    assert!(rejection["result"].get("settlement").is_none());
    assert_eq!(
        error_test::terminal(&o.stderr).unwrap()["outcome"],
        "rejected"
    );
    let o = spawn(request("printf 123456789", "/tmp", 2, 4))
        .wait_with_output()
        .unwrap();
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(excerpt(&v, "stdout"), b"1234");
    assert_eq!(v["result"]["stdout"]["excerpt"]["truncated"], true);
}
#[test]
fn timeout_kills_command_and_does_not_claim_success() {
    let start = Instant::now();
    let o = spawn(request("sleep 30", "/tmp", 1, 100))
        .wait_with_output()
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(o.status.code(),Some(1));
    assert_eq!(
        error_test::terminal(&o.stderr).unwrap()["outcome"],
        "limit"
    );
}
#[test]
fn cancellation_cleans_up_command_group() {
    let d = tempfile::tempdir().unwrap();
    let ready = d.path().join("ready");
    let later = d.path().join("later");
    let cmd = format!(
        "printf 'cancel\\377'; touch '{}'; sleep 2; touch '{}'",
        ready.display(),
        later.display()
    );
    let mut r = request(&cmd, "/tmp", 5, 3);
    r["config"]["capture_directory"] = json!(d.path());
    let child = spawn(r);
    let start = Instant::now();
    while !ready.exists() {
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(10));
    }
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(
        error_test::terminal(&o.stderr).unwrap()["outcome"],
        "cancelled"
    );
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["result"]["stdout"]["retained"]["complete"], true);
    assert_eq!(
        std::fs::read(d.path().join("stdout.bin")).unwrap(),
        b"cancel\xff"
    );
    std::thread::sleep(Duration::from_millis(2100));
    assert!(!later.exists());
}
#[test]
fn no_same_group_background_job_retained_after_shell_exit() {
    let start = Instant::now();
    let o = spawn(request("sleep 30 & printf done", "/tmp", 5, 100))
        .wait_with_output()
        .unwrap();
    assert!(o.status.success());
    assert!(start.elapsed() < Duration::from_secs(2));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(excerpt(&v, "stdout"), b"done");
}

#[test]
fn eof_before_shell_exit_still_observes_timeout() {
    let start = Instant::now();
    let o = spawn(request("exec >/dev/null 2>&1; sleep 30", "/tmp", 1, 100))
        .wait_with_output()
        .unwrap();
    let partial: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(partial["result"]["result_complete"],false);
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["outcome"], "limit");
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["code"], "timeout");
    assert!(start.elapsed() < Duration::from_secs(5));
}
#[test]
fn redirected_background_child_is_stopped_even_when_pipes_already_closed() {
    let d = tempfile::tempdir().unwrap();
    let ready = d.path().join("ready");
    let later = d.path().join("later");
    let cmd = format!(
        "(touch '{}'; sleep 1; touch '{}') >/dev/null 2>&1 & while [ ! -e '{}' ]; do sleep 0.01; done; printf done; exit 7",
        ready.display(),
        later.display(),
        ready.display()
    );
    let o = spawn(request(&cmd, "/tmp", 5, 100))
        .wait_with_output()
        .unwrap();
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["result"]["exit_code"], 7);
    assert_eq!(excerpt(&v, "stdout"), b"done");
    std::thread::sleep(Duration::from_millis(1100));
    assert!(!later.exists());
}
#[test]
fn signalled_shell_reports_its_actual_status() {
    let o = spawn(request("kill -TERM $$", "/tmp", 5, 100))
        .wait_with_output()
        .unwrap();
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v.get("status").is_none());
    assert!(v["result"]["exit_code"].is_null());
    assert_eq!(v["result"]["signal"], 15);
    assert_eq!(v["result"]["command_success"], false);
}
#[test]
fn escaped_pipe_holder_is_reported_as_uncertain_not_completed() {
    // Escape is deliberate fixture behavior, not supported background execution.
    // The holder exits itself shortly after the bounded drain, requiring no late
    // numeric-PID cleanup by the test or tool.
    let start = Instant::now();
    let o = spawn(request("setsid sleep 4 & wait", "/tmp", 1, 100))
        .wait_with_output()
        .unwrap();
    let partial: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(partial["result"]["result_complete"],false);
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["outcome"], "failed");
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["code"], "output_drain_uncertain");
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["settlement"], "uncertain");
    assert_eq!(o.status.code(),Some(1));
    assert!(start.elapsed() < Duration::from_secs(5));
    std::thread::sleep(
        Duration::from_secs(4).saturating_sub(start.elapsed()) + Duration::from_millis(100),
    );
}

#[test]
fn oversized_binary_output_retained_exactly_with_bounded_wire_excerpts() {
    let d = tempfile::tempdir().unwrap();
    let command = "/usr/bin/python3 -c 'import os; os.write(1, bytes(range(256))*9000); os.write(2, bytes(range(255,-1,-1))*9000)'";
    let mut r = request(command, "/tmp", 5, 7);
    r["config"]["capture_directory"] = json!(d.path());
    let o = spawn(r).wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(o.stdout.len() < 2000);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    for (stream, raw) in [
        ("stdout", (0..=255u8).collect::<Vec<_>>().repeat(9000)),
        ("stderr", (0..=255u8).rev().collect::<Vec<_>>().repeat(9000)),
    ] {
        assert_eq!(excerpt(&v, stream), raw[..7]);
        assert_eq!(v["result"][stream]["excerpt"]["truncated"], true);
        assert_eq!(v["result"][stream]["retained"]["complete"], true);
        assert_eq!(v["result"][stream]["retained"]["bytes_written"], raw.len());
        assert_eq!(
            std::fs::read(d.path().join(format!("{stream}.bin"))).unwrap(),
            raw
        );
    }
}
#[test]
fn artifact_off_preserves_invalid_bytes_in_excerpt_without_recording() {
    let d = tempfile::tempdir().unwrap();
    let o = spawn(request(
        "printf '\\377\\376'; printf '\\200' >&2",
        d.path().to_str().unwrap(),
        2,
        100,
    ))
    .wait_with_output()
    .unwrap();
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(excerpt(&v, "stdout"), [255, 254]);
    assert_eq!(excerpt(&v, "stderr"), [128]);
    assert!(v["result"]["stdout"]["retained"].is_null());
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
}
#[test]
fn failed_capture_setup_never_launches_and_preserves_existing_bytes() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("stdout.bin");
    std::fs::write(&file, b"original evidence").unwrap();
    let marker = d.path().join("should-not-run");
    let mut r = request(&format!("touch '{}'", marker.display()), "/tmp", 2, 100);
    r["config"]["capture_directory"] = json!(d.path());
    let o = spawn(r).wait_with_output().unwrap();
    let partial: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(partial["result"]["result_complete"],false);
    assert_eq!(o.status.code(),Some(1));
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["code"], "output_capture_setup_failed");
    assert!(!marker.exists());
    assert_eq!(std::fs::read(file).unwrap(), b"original evidence");
}
#[test]
fn timeout_retains_partial_exact_output_and_actual_process_status() {
    let d = tempfile::tempdir().unwrap();
    let mut r = request(
        "printf 'partial\\377'; printf 'err\\200' >&2; sleep 30",
        "/tmp",
        1,
        3,
    );
    r["config"]["capture_directory"] = json!(d.path());
    let o = spawn(r).wait_with_output().unwrap();
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(o.status.code(),Some(1));
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["outcome"], "limit");
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["code"], "timeout");
    assert_eq!(v["result"]["process_settled"], true);
    assert_eq!(
        std::fs::read(d.path().join("stdout.bin")).unwrap(),
        b"partial\xff"
    );
    assert_eq!(
        std::fs::read(d.path().join("stderr.bin")).unwrap(),
        b"err\x80"
    );
    // Complete pipe capture does NOT mean a completed command.
    assert_eq!(v["result"]["stdout"]["retained"]["complete"], true);
    assert_eq!(excerpt(&v, "stdout"), b"par");
}

#[test]
fn recording_write_failure_reports_exact_partial_file_and_does_not_repeat_command() {
    use std::os::unix::process::CommandExt;
    let d = tempfile::tempdir().unwrap();
    let marker = d.path().join("effects");
    let cmd = format!(
        "printf x >> '{}'; printf '{}\\377'; sleep 30",
        marker.display(),
        "a".repeat(200)
    );
    let mut r = request(&cmd, "/tmp", 5, 17);
    r["config"]["capture_directory"] = json!(d.path());
    let mut command = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"));
    // Deterministic file-write failure in the child only. Pipes remain writable;
    // SIGXFSZ is ignored so the tool can report EFBIG and finish safe cleanup.
    unsafe {
        command.pre_exec(|| {
            let limit = nix::libc::rlimit {
                rlim_cur: 64,
                rlim_max: 64,
            };
            if nix::libc::setrlimit(nix::libc::RLIMIT_FSIZE, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if nix::libc::signal(nix::libc::SIGXFSZ, nix::libc::SIG_IGN) == nix::libc::SIG_ERR {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{r}\n").as_bytes())
        .unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(o.status.code(),Some(1));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["outcome"], "failed");
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["code"], "output_capture_failed");
    assert_eq!(v["result"]["process_settled"], true);
    let stream = &v["result"]["stdout"];
    assert_eq!(stream["retained"]["bytes_written"], 64);
    assert_eq!(stream["retained"]["complete"], false);
    assert!(stream["retained"]["write_error"].is_string());
    assert_eq!(excerpt(&v, "stdout"), vec![b'a'; 17]);
    assert_eq!(
        std::fs::read(d.path().join("stdout.bin")).unwrap(),
        vec![b'a'; 64]
    );
    assert_eq!(std::fs::read(marker).unwrap(), b"x");
}

#[test]
fn invoke_begins_after_newline_without_eof() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("started");
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped())
        .stderr(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let r = request(&format!("touch '{}'", marker.display()), "/tmp", 2, 32);
    input.write_all(format!("{r}\n").as_bytes()).unwrap();
    let start = Instant::now();
    while !marker.exists() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
    if !marker.exists() { child.kill().unwrap(); }
    let output = child.wait_with_output().unwrap();
    assert!(marker.exists(), "execution waited for EOF");
    assert!(output.status.success());
    drop(input);
}

#[test]
fn framing_rejections_and_old_interface_are_distinct() {
    for (bytes, framed) in [
        (b"{bad}\n".to_vec(), true),
        (b"{}".to_vec(), false),
        (Vec::new(), false),
        ([vec![b' '; 1_048_577], vec![b'\n']].concat(), false),
        (b"{\"version\":1,\"call_id\":\"old\",\"name\":\"exec\",\"arguments\":{}}\n".to_vec(), true),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
            .arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped())
            .stderr(Stdio::piped()).spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(&bytes);
        let output = child.wait_with_output().unwrap();
        if framed {
            let response: Value = error_test::terminal(&output.stderr).unwrap();
            assert_eq!(response["outcome"], "rejected");
            assert_eq!(response["code"], "invalid_request");
        } else {
            assert_eq!(output.status.code(), Some(2));
            assert!(output.stdout.is_empty());
        }
    }
    for args in [vec![], vec!["--describe"], vec!["invoke", "extra"],
        vec!["invoke", "--observation-socket-path", "/tmp/observer"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
            .args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn partial_capture_setup_reports_created_files_without_launching() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("stderr.bin"), b"original").unwrap();
    let marker = d.path().join("not-run");
    let mut r = request(&format!("touch '{}'", marker.display()), "/tmp", 2, 100);
    r["config"]["capture_directory"] = json!(d.path());
    let o = spawn(r).wait_with_output().unwrap();
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(error_test::terminal(&o.stderr).unwrap()["code"], "output_capture_setup_failed");
    assert_eq!(v["result"]["capture_setup"]["created_files"], json!([d.path().join("stdout.bin")]));
    assert!(!marker.exists());
    assert_eq!(std::fs::read(d.path().join("stderr.bin")).unwrap(), b"original");
}

#[test]
fn completed_response_survives_signal_during_delivery() {
    use std::io::Read;
    let mut r = request("head -c 100000 /dev/zero", "/tmp", 10, 100000);
    r["request_id"] = json!("late-signal");
    let mut child = spawn(r);
    let mut stdout = child.stdout.take().unwrap();
    let mut bytes = vec![0];
    stdout.read_exact(&mut bytes).unwrap(); // Operation already settled; delivery is blocked.
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGTERM).unwrap();
    stdout.read_to_end(&mut bytes).unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(v.get("status").is_none());
    assert_eq!(v["request_id"], "late-signal");
    assert_eq!(v["result"]["process_settled"], true);
    assert!(v.get("error").is_none());
    assert!(v.get("settlement").is_none());
}

#[test]
fn maximum_json_escaped_text_excerpts_fit_declared_serialized_bound() {
    let mut r = request("head -c 1048576 /dev/zero; head -c 1048576 /dev/zero >&2", "/tmp", 10, 1_048_576);
    r["request_id"] = json!("é".repeat(128));
    let o = spawn(r).wait_with_output().unwrap();
    assert!(o.status.success());
    assert!(o.stdout.ends_with(b"\n"));
    assert!(o.stdout.len() - 1 <= 16_777_216);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v.get("status").is_none());
    assert_eq!(v["request_id"], "é".repeat(128));
    for stream in ["stdout", "stderr"] {
        assert_eq!(v["result"][stream]["excerpt"]["encoding"], "utf-8");
        assert_eq!(excerpt(&v, stream), vec![0; 1_048_576]);
        assert_eq!(v["result"][stream]["excerpt"]["truncated"], false);
        assert_eq!(v["result"][stream]["retained"], Value::Null);
    }
}
