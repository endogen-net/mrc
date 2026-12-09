use mrc_discovery_protocol as error_test_wire;
#[path="../../../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use mrc_discovery_protocol::{component::*, report::Report, Discovery};
use serde_json::{Value, json};
use std::{io::{Read, Write}, os::unix::net::UnixListener, process::{Child, Command, Stdio}, thread, time::{Duration, Instant}};
use tempfile::TempDir;
const BIN: &str = env!("CARGO_BIN_EXE_mrc-contract-fixture");
const BOUND: usize = 16_385;
fn request(op: &str) -> Value {
    json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":op,"input":if op == "report" { json!({"command_exit":0}) } else { json!({}) },"config":{},"request_id":"request-α"})
}
fn wire(v: &Value) -> Vec<u8> { format!("{v}\n").into_bytes() }
fn spawn(args: &[&str]) -> Child {
    Command::new(BIN).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}
// Test-local bounded retention while draining BOTH streams to EOF. Never block
// on one full pipe while ignoring the other. Excess bytes are not success.
fn drain(mut stream: impl Read) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new(); let mut over = false; let mut chunk = [0; 1024];
    loop {
        let n = stream.read(&mut chunk).unwrap(); if n == 0 { break; }
        let keep = n.min(BOUND - bytes.len()); bytes.extend_from_slice(&chunk[..keep]); over |= keep != n;
    }
    (bytes, over)
}
struct Received { exit: Option<i32>, stdout: Vec<u8>, stderr: Vec<u8>, over: bool }
fn finish(mut child: Child) -> Received {
    let out = child.stdout.take().unwrap(); let err = child.stderr.take().unwrap();
    let stdout = thread::spawn(move || drain(out)); let stderr = thread::spawn(move || drain(err));
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() { break s; }
        if start.elapsed() > Duration::from_secs(5) { child.kill().unwrap(); let _ = child.wait(); panic!("fixture failed finite completion"); }
        thread::sleep(Duration::from_millis(5));
    };
    let (stdout, a) = stdout.join().unwrap(); let (stderr, b) = stderr.join().unwrap();
    Received { exit:status.code(), stdout, stderr, over:a || b }
}
fn raw(args: &[&str], bytes: &[u8]) -> Received {
    let mut child = spawn(args); child.stdin.take().unwrap().write_all(bytes).unwrap(); finish(child)
}
fn invoke(v: &Value) -> Received { raw(&["invoke"], &wire(v)) }
fn product(out: &Received) -> Value {
    assert!(!out.over); assert!(out.stdout.ends_with(b"\n"));
    assert_eq!(out.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    let p: Product<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(p.version, 1); assert_eq!(p.request_id.as_deref(), Some("request-α"));
    assert_eq!(p.trace_id.to_string(), "550e8400-e29b-41d4-a716-446655440000");
    p.result
}
fn record(out: &Received) -> Value {
    assert!(!out.over); assert!(out.stderr.len() <= 2049); assert!(out.stderr.ends_with(b"\n"));
    assert_eq!(out.stderr.iter().filter(|b| **b == b'\n').count(), 1);
    let report: Report = mrc_discovery_protocol::codec::decode(&out.stderr, BOUND).unwrap();
    serde_json::to_value(report).unwrap()
}
#[test]
fn discovery_is_static_and_single_request_without_eof() {
    let out = raw(&["describe", "--json"], b"");
    assert_eq!(out.exit, Some(EXIT_SUCCESS)); assert!(out.stderr.is_empty());
    let d: Discovery = serde_json::from_slice(&out.stdout).unwrap();
    let c = &d.contracts[0]; assert_eq!(c.invocation, ["invoke"]);
    let execution = c.execution.as_ref().unwrap(); assert_eq!(execution.requests_per_process, 1);
    assert_eq!(execution.exits.delivery_failure, EXIT_DELIVERY_FAILURE);
    assert_eq!(execution.messages.max_frame_bytes, 65536);
    assert!(c.request["properties"]["output_targets"].is_object());
    assert!(c.request["properties"].get("observation").is_none());
    assert!(c.request["properties"].get("error_socket").is_none());
    let mut child = spawn(&["invoke"]); let mut input = child.stdin.take().unwrap();
    input.write_all(&wire(&request("report"))).unwrap();
    // Keeping stdin open cannot prevent completion; a second frame is ignored.
    let out = finish(child); drop(input); assert_eq!(out.exit, Some(0)); assert_eq!(product(&out)["complete"], true);
    let mut bytes = wire(&request("report")); bytes.extend(wire(&request("fail")));
    let out = raw(&["invoke"], &bytes); assert_eq!(out.exit, Some(0)); assert!(out.stderr.is_empty());
    assert_eq!(product(&out)["complete"], true);
}
#[test]
fn successful_report_distinguishes_command_exit_and_warning() {
    let mut v = request("report"); v["input"]["command_exit"] = json!(7);
    let out = invoke(&v); assert_eq!(out.exit, Some(0)); assert!(out.stderr.is_empty());
    assert_eq!(product(&out), json!({"complete":true,"command_exit":7,"command_success":false}));
    let out = invoke(&request("warn")); assert_eq!(out.exit, Some(0)); assert_eq!(product(&out)["complete"], true);
    let msg = record(&out); assert_eq!(msg["level"], "warning"); assert_eq!(msg["request_id"], "request-α");
    assert!(msg.get("outcome").is_none()); assert!(msg.get("settlement").is_none());
}
#[test]
fn failures_partial_evidence_and_rejections_never_use_stdout_errors() {
    let out = invoke(&request("fail")); assert_eq!(out.exit, Some(1)); assert!(out.stdout.is_empty());
    let msg = record(&out); assert_eq!(msg["outcome"], "failed"); assert_eq!(msg["request_id"], "request-α");
    let out = invoke(&request("partial")); assert_eq!(out.exit, Some(1));
    assert_eq!(product(&out), json!({"complete":false,"bytes_received":7}));
    assert_eq!(record(&out)["facts"], json!({"complete":false,"bytes_received":7}));
    for bytes in [b"".to_vec(), b"{}".to_vec(), b"not json\n".to_vec(), vec![b'x'; 16_385], b"{\"protocol\":1,\"protocol\":1}\n".to_vec()] {
        let out = raw(&["invoke"], &bytes); assert_eq!(out.exit, Some(2)); assert!(out.stdout.is_empty()); assert_eq!(record(&out)["outcome"], "rejected");
    }
    let out = raw(&["invoke", "--stream"], b""); assert_eq!(out.exit, Some(2)); assert_eq!(record(&out)["code"], "invalid_cli");
}
#[test]
fn socket_invalids_and_ids_are_rejected_before_connections_and_secret_safe() {
    let dir = TempDir::new().unwrap(); let socket = dir.path().join("listener"); let listener = UnixListener::bind(&socket).unwrap(); listener.set_nonblocking(true).unwrap();
    for selection in [Value::Null, json!({}), json!({"socket_path":"relative"}), json!({"socket_path":"/tmp/\u{0}"}), json!({"socket_path":format!("/{}", "s".repeat(108))}), json!({"socket_path":socket,"extra":true})] {
        for field in ["observation", "error_socket"] {
            let mut v = request("report"); v[field] = selection.clone();
            let out = invoke(&v); assert_eq!(out.exit, Some(2)); assert!(out.stdout.is_empty()); assert_eq!(record(&out)["code"], "socket_invalid");
        }
    }
    let mut v = request("report"); select_output(&mut v,"error_socket",&(socket),&["error","warning"]); v["config"] = json!({"token":"SECRET_SENTINEL"});
    let out = invoke(&v); assert_eq!(out.exit, Some(2)); assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_SENTINEL"));
    assert_eq!(record(&out)["request_id"], "request-α"); assert!(listener.accept().is_err());
    for id in [Value::Null, json!(""), json!(42), json!("α".repeat(129))] {
        let mut v = request("report"); v["request_id"] = id;
        let out = invoke(&v); assert_eq!(out.exit, Some(2)); assert!(record(&out).get("request_id").is_none());
    }
}
#[test]
fn selected_warning_is_a_framed_projection_of_constructed_record() {
 let dir=TempDir::new().unwrap();let path=dir.path().join("receiver.sock");let listener=UnixListener::bind(&path).unwrap();
 let mut v=request("warn");v["output_targets"]=json!([{"id":"warnings","socket_path":path,"select":{"kinds":["warning"],"components":[]}}]);
 let out=invoke(&v);assert_eq!(out.exit,Some(0));
 let (mut stream,_)=listener.accept().unwrap();let mut bytes=String::new();stream.read_to_string(&mut bytes).unwrap();
 let records:Vec<Value>=bytes.lines().map(|line|serde_json::from_str(line).unwrap()).collect();
 assert_eq!(records.len(),1);assert_eq!(records[0]["target_id"],"warnings");error_test::assert_projections(&[records[0]["values"][""].clone()], &out.stderr);
}


#[test]
fn required_stdout_or_stderr_delivery_failure_exits_three() {
    let mut child = spawn(&["invoke"]); drop(child.stdout.take());
    child.stdin.take().unwrap().write_all(&wire(&request("large"))).unwrap();
    let err = thread::spawn({ let stream = child.stderr.take().unwrap(); move || drain(stream) });
    assert_eq!(child.wait().unwrap().code(), Some(3));
    let (stderr, over) = err.join().unwrap(); assert!(!over); let msg: Value = serde_json::from_slice(&stderr).unwrap(); assert_eq!(msg["outcome"], "delivery_failed");
    let dir = TempDir::new().unwrap(); let path = dir.path().join("error"); let listener = UnixListener::bind(&path).unwrap();
    let mut v = request("warn"); v["output_targets"] = json!([{"id":"warnings","socket_path":path,"select":{"kinds":["warning"],"components":[]}}]);
    let mut child = spawn(&["invoke"]); drop(child.stderr.take()); child.stdin.take().unwrap().write_all(&wire(&v)).unwrap();
    let out = thread::spawn({ let stream = child.stdout.take().unwrap(); move || drain(stream) });
    assert_eq!(child.wait().unwrap().code(), Some(3)); assert!(!out.join().unwrap().0.is_empty());
    let (mut stream, _) = listener.accept().unwrap(); stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap(); let mut copy = Vec::new(); stream.read_to_end(&mut copy).unwrap();
    let msg: Value = serde_json::from_slice(&copy).unwrap(); assert_eq!(msg["values"][""]["level"], "warning");
    // Optional copy does not repair required stderr delivery failure.
}

// Reference assertions for adapter consumption, not a reusable process framework.
// Production adapters still need migration and owner-specific validation.
fn accepted(out: &Received) -> (bool, usize, usize) {
    let mut structured = 0; let mut diagnostics = 0; let mut terminal_error = false;
    for bytes in out.stderr.split_inclusive(|b| *b == b'\n') {
        if bytes.len() > 2049 || !bytes.ends_with(b"\n") { diagnostics += 1; continue; }
        let value: Value = match serde_json::from_slice(bytes) { Ok(v) => v, Err(_) => { diagnostics += 1; continue; } };
        if mrc_discovery_protocol::codec::decode::<Report>(bytes, BOUND).is_err()
            || value["version"] != mrc_discovery_protocol::report::VERSION || value["component"] != "mrc-contract-fixture"
            || value["request_id"] != "request-α" { diagnostics += 1; continue; }
        structured += 1; terminal_error |= value["level"] == "error";
    }
    let valid = serde_json::from_slice::<Product<Value>>(&out.stdout).ok().is_some_and(|p|
        p.version == 1 && p.request_id.as_deref() == Some("request-α") && p.result["complete"] == true);
    (out.exit == Some(0) && !out.over && valid && out.stdout.ends_with(b"\n") && diagnostics == 0 && !terminal_error, structured, diagnostics)
}
fn synthetic(script: &str) -> Received {
    let child = Command::new("/bin/sh").args(["-c", script]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap(); finish(child)
}
#[test]
fn dependency_consumption_requires_product_correlation_and_successful_completion() {
    for op in ["report", "warn"] { assert!(accepted(&invoke(&request(op))).0); }
    for op in ["fail", "partial"] { assert!(!accepted(&invoke(&request(op))).0); }
    let p = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"request_id":"request-α","result":{"complete":true}});
    assert!(!accepted(&synthetic(&format!("printf '%s\\n' '{p}'; exit 1"))).0);
    assert!(!accepted(&synthetic("exit 0")).0);
    assert!(!accepted(&synthetic("printf '{\"protocol\":'; exit 0")).0);
    let mut wrong = p.clone(); wrong["request_id"] = json!("other");
    assert!(!accepted(&synthetic(&format!("printf '%s\\n' '{wrong}'"))).0);
    let mut partial = p.clone(); partial["result"]["complete"] = json!(false);
    assert!(!accepted(&synthetic(&format!("printf '%s\\n' '{partial}'"))).0);
    let out = synthetic(&format!("printf '%s\\n' '{p}'; printf '%s\\n' 'runtime panic: private diagnostic' >&2; exit 1"));
    let (ok, records, raw) = accepted(&out); assert!(!ok); assert_eq!(records, 0); assert_eq!(raw, 1);
    // Both streams exceed pipe capacity; retention is bounded, drainage completes.
    let out = synthetic("i=0; while [ $i -lt 1000 ]; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\\n'; printf 'yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy\\n' >&2; i=$((i+1)); done");
    assert!(out.over); assert_eq!(out.stdout.len(), BOUND); assert_eq!(out.stderr.len(), BOUND); assert!(!accepted(&out).0);
}
#[test]
fn a_prefix_can_be_delivered_before_output_failure() {
    use std::os::fd::AsRawFd;
    let mut child = spawn(&["invoke"]);
    let mut stdout = child.stdout.take().unwrap();
    // Linux fixture: make a product larger than the pipe, before sending input.
    assert_eq!(unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETPIPE_SZ, 4096) }, 4096);
    child.stdin.take().unwrap().write_all(&wire(&request("large"))).unwrap(); let mut prefix = [0; 32]; stdout.read_exact(&mut prefix).unwrap(); drop(stdout);
    let err = thread::spawn({ let stream = child.stderr.take().unwrap(); move || drain(stream) });
    assert_eq!(child.wait().unwrap().code(), Some(3)); let (stderr, _) = err.join().unwrap();
    assert!(serde_json::from_slice::<Product<Value>>(&prefix).is_err());
    assert_eq!(serde_json::from_slice::<Value>(&stderr).unwrap()["outcome"], "delivery_failed");
}

#[test]
fn saturated_optional_listener_does_not_become_required_work() {
    use std::os::fd::AsRawFd;
    let dir = TempDir::new().unwrap(); let path = dir.path().join("stalled");
    let listener = UnixListener::bind(&path).unwrap();
    // Explicitly saturate Linux's accept queue instead of relying on timing.
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
    let _queued = std::os::unix::net::UnixStream::connect(&path).unwrap();
    let mut v = request("warn"); v["output_targets"] = json!([{"id":"warnings","socket_path":path,"select":{"kinds":["warning"],"components":[]}}]);
    let start = Instant::now(); let out = invoke(&v);
    assert_eq!(out.exit, Some(0)); assert!(start.elapsed() < Duration::from_secs(2)); assert_eq!(record(&out)["level"], "warning");
}

#[test]
fn trace_rejection_precedes_connections_and_never_invents_correlation() {
    let dir=TempDir::new().unwrap();let socket=dir.path().join("trace-listener");
    let listener=UnixListener::bind(&socket).unwrap();listener.set_nonblocking(true).unwrap();
    for invalid in [None,Some(Value::Null),Some(json!("invalid")),Some(json!(42))] {
        let mut value=request("report");
        select_output(&mut value,"observation",&(socket),&["diagnostic"]);
        match invalid {Some(v)=>{value["trace_id"]=v},None=>{value.as_object_mut().unwrap().remove("trace_id");}}
        let out=invoke(&value);assert_eq!(out.exit,Some(EXIT_INPUT_REJECTION));assert!(out.stdout.is_empty());
        let message=record(&out);assert!(message.get("trace_id").is_none());assert!(message["timestamp_ms"].is_i64());
        assert!(listener.accept().is_err());
    }
    let mut value=request("report");value["operation"]=json!("unknown");
    let message=record(&invoke(&value));assert_eq!(message["trace_id"],value["trace_id"]);
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}
