use protocol as error_test_wire;
#[path="../../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
mod support;
use serde_json::{Value, json};
use std::{fs, io::{BufRead, BufReader, Write}, os::unix::fs::PermissionsExt, process::{Command, Stdio}, thread, time::{Duration, Instant}};
use tempfile::TempDir;
const TOOL: &str = env!("CARGO_BIN_EXE_mrc-tool-understanding");
fn request(binary: &str, operation: &str) -> Value {
    let mut v = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":operation,"input":{},"request_id":"call-1",
        "config":{"test_target_binary":binary,"database_path":"/no-implicit-store.sqlite","scope_id":"scope","timeout_seconds":2}});
    if operation == "understanding_publish" {
        v["input"] = json!({"content":"synthesis"});
        v["config"]["coverage"] = json!({"through_ordinal":2,"through_interaction_id":"interaction-2"});
        v["config"]["expected_revision"] = json!(0);
    }
    v
}
fn raw(bytes: &[u8]) -> std::process::Output {
    let (bound,_gate)=support::bind(bytes);let bytes=&bound[..];
    let mut child = Command::new(TOOL).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}
fn invoke(v: &Value) -> Value {
    let mut bytes = serde_json::to_vec(v).unwrap(); bytes.push(b'\n');
    let out = raw(&bytes);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    serde_json::from_str(&text).unwrap()
}
fn failed(v: &Value) -> (Value, Value) {
    let out = raw(format!("{v}\n").as_bytes());
    assert!(matches!(out.status.code(), Some(1 | 2)));
    let record: Value = error_test::terminal(&out.stderr).unwrap();
    assert_eq!(record["protocol"], "mrc-message");
    assert_eq!(record["component"], "mrc-tool-understanding");
    assert_eq!(record["level"], "error");
    let product = if out.stdout.is_empty() { Value::Null } else {
        let product: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(product["result"]["result_complete"], false);
        assert!(product.get("status").is_none());
        product
    };
    (product, record)
}
fn fixture(dir: &TempDir, body: &str) -> String {
    let p = dir.path().join("dependency");
    fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    p.to_str().unwrap().to_owned()
}
fn completed_record() -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","request_id":"call-1","result":{"understanding":{
        "id":"understanding-1","scope_id":"scope","understanding_type":"consolidation","revision":1,"content":"synthesis",
        "coverage":{"through_ordinal":2,"through_interaction_id":"interaction-2"},"created_at":"2026-10-07T00:00:00Z"}}})
}
fn reply_fixture(dir: &TempDir, reply: &Value, exit: i32) -> String {
    let path = dir.path().join("reply"); fs::write(&path, format!("{reply}\n")).unwrap();
    let script=dir.path().join("dependency");let path=serde_json::to_string(path.to_str().unwrap()).unwrap();
    fs::write(&script,format!("#!/usr/bin/python3\nimport sys,json,pathlib\nr=json.load(sys.stdin)\ns=pathlib.Path({path}).read_text()\ns=s.replace('\"request_id\":\"call-1\"','\"request_id\":'+json.dumps(r['request_id']))\nsys.stdout.write(s)\nsys.exit({exit})\n")).unwrap();fs::set_permissions(&script,fs::Permissions::from_mode(0o700)).unwrap();script.to_str().unwrap().into()
}
#[test]
fn discovery_and_newline_without_eof() {
    let out = Command::new(TOOL).args(["describe", "--json"]).output().unwrap();
    assert!(out.status.success());
    let d: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(d["component"]["id"], "mrc-tool-understanding");
    assert_eq!(d["contracts"][0]["max_input_bytes"], 1_048_576);
    let v = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"describe_tools","input":{},"config":{}});
    let mut child = Command::new(TOOL).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.as_mut().unwrap(), "{v}").unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(reply["result"]["tools"][0]["name"], "understanding_publish");
    let schema = &reply["result"]["tools"][0]["parameters"];
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["content"]));
    drop(child.stdin.take()); assert!(child.wait().unwrap().success());
    assert_eq!(Command::new(TOOL).args(["invoke", "--stream"]).status().unwrap().code(), Some(2));
}
#[test]
fn protected_fields_invalid_config_and_duplicates_never_spawn() {
    let dir = TempDir::new().unwrap(); let marker = dir.path().join("spawned");
    let binary = fixture(&dir, &format!("echo spawned > '{}'", marker.display()));
    for key in ["scope_id", "understanding_type", "coverage", "expected_revision", "database_path", "test_target_binary", "config", "timeout_seconds"] {
        let mut v = request(&binary, "understanding_publish"); v["input"][key] = json!("override");
        assert_eq!(failed(&v).1["code"], "invalid_request", "{key}");
    }
    for (key, value) in [("coverage", json!({"through_ordinal":2})), ("expected_revision", json!(null)), ("timeout_seconds", json!(0)), ("scope_id", json!(null)), ("runtime_gate", json!({"adapter_binary":"relative","socket_path":"/s"})), ("unexpected", json!(true))] {
        let mut v = request(&binary, "understanding_publish"); v["config"][key] = value;
        assert_eq!(failed(&v).1["code"], "invalid_request");
    }
    let mut v = request(&binary, "understanding_publish"); v["input"]["content"] = json!("x".repeat(524_289));
    assert_eq!(failed(&v).1["code"], "invalid_request");
    let mut v = request("/", "understanding_publish");
    v["config"] = json!({"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/socket"},"database_path":"/d","scope_id":"s","expected_revision":0,"coverage":{"through_ordinal":0}});
    v["input"]["content"] = json!("\0".repeat(170_000));
    let extra = 1_048_576 - serde_json::to_vec(&v).unwrap().len();
    v["input"]["content"] = json!(format!("{}{}", "\0".repeat(170_000), "x".repeat(extra)));
    // Incoming frame fits exactly; normalized forwarding adds fixed type and null boundary.
    assert_eq!(serde_json::to_vec(&v).unwrap().len(), 1_048_576);
    assert_eq!(failed(&v).1["code"], "request_limit");
    let v = request(&binary, "understanding_publish").to_string().replace("\"content\":\"synthesis\"", "\"content\":\"first\",\"content\":\"second\"");
    let out = raw(format!("{v}\n").as_bytes()); assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"], "invalid_request");
    assert!(!marker.exists());
}
#[test]
fn missing_malformed_mismatched_and_lost_dependency() {
    let dir = TempDir::new().unwrap();
    let v = request(dir.path().join("missing").to_str().unwrap(), "understanding_publish");
    let (_, out) = failed(&v); assert_eq!(out["code"], "runtime_gate_failed"); assert!(out.get("settlement").is_none());
    for body in ["IFS= read -r request\nprintf 'not JSON\\n'", "IFS= read -r request\nexit 0", "IFS= read -r request\nprintf '{}\\n{}\\n'"] {
        let binary = fixture(&dir, body); let (_, out) = failed(&request(&binary, "understanding_publish"));
        assert_eq!(out["code"], "dependency_response_invalid"); assert_eq!(out["settlement"], "uncertain");
    }
    for mutation in ["scope", "revision", "coverage", "correlation", "protocol", "extra", "error", "content", "missing", "duplicate"] {
        let mut reply = completed_record();
        match mutation {
            "scope" => reply["result"]["understanding"]["scope_id"] = json!("other"),
            "revision" => reply["result"]["understanding"]["revision"] = json!(2),
            "coverage" => reply["result"]["understanding"]["coverage"]["through_ordinal"] = json!(3),
            "correlation" => reply["request_id"] = json!("other"),
            "protocol" => reply["protocol"] = json!("mrc-understanding"),
            "extra" => reply["extra"] = json!(true),
            "error" => reply["error"] = json!({"code":"conflict","message":"bad"}),
            "content" => reply["result"]["understanding"]["content"] = json!("other"),
            "missing" => { reply["result"].as_object_mut().unwrap().remove("understanding"); },
            _ => {},
        }
        let binary = reply_fixture(&dir, &reply, 0);
        if mutation == "duplicate" { fs::write(dir.path().join("reply"), format!("{}\n", reply.to_string().replace("\"revision\":1", "\"revision\":0,\"revision\":1"))).unwrap(); }
        let (_, out) = failed(&request(&binary, "understanding_publish"));
        assert_eq!(out["code"], "dependency_response_invalid", "{mutation}"); assert_eq!(out["settlement"], "uncertain");
    }
    let binary = reply_fixture(&dir, &completed_record(), 1);
    let (product, out) = failed(&request(&binary, "understanding_publish"));
    assert_eq!(out["code"], "dependency_session_failed");
    assert_eq!(product["result"]["understanding"]["revision"], 1); assert!(out.get("settlement").is_none());
}
#[test]
fn dependency_conflict_limit_and_uncertainty_are_preserved_safely() {
    let dir = TempDir::new().unwrap();
    for (status, code, uncertain) in [("failed", "conflict", false), ("limit", "response_limit", false), ("cancelled", "cancelled", false), ("failed", "transaction_unconfirmed", true)] {
        let mut record = json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","trace_id":"00000000-0000-0000-0000-000000000001","timestamp_ms":1,"component":"mrc-understanding","level":"error","code":code,"message":"do not echo this secret","outcome":status,"request_id":"call-1"});
        if uncertain { record["settlement"] = json!("uncertain"); record["facts"] = json!({"transaction":"unconfirmed"}); }
        let binary=dir.path().join("dependency");let encoded=serde_json::to_string(&record.to_string()).unwrap();
        fs::write(&binary,format!("#!/usr/bin/python3\nimport json,sys\nr=json.load(sys.stdin)\ne=json.loads({encoded})\ne['request_id']=r['request_id']\nprint(json.dumps(e),file=sys.stderr)\nsys.exit(1)\n")).unwrap();fs::set_permissions(&binary,fs::Permissions::from_mode(0o700)).unwrap();let binary=binary.to_str().unwrap();
        let (_, out) = failed(&request(&binary, "understanding_publish"));
        assert_eq!(out["outcome"], status); assert_eq!(out["code"], code);
        assert_eq!(out.get("settlement").is_some(), uncertain); assert!(!out.to_string().contains("secret"));
    }
}
#[test]
fn contradictory_dependency_exits_never_establish_cancellation() {
    let dir = TempDir::new().unwrap();
    for operation in ["understanding_publish", "understanding_current"] {
        for (exit, outcome, code) in [(2, "cancelled", "cancelled"), (3, "failed", "database_error"),
            (1, "rejected", "invalid_request"), (0, "cancelled", "cancelled"), (9, "failed", "database_error")] {
            let record = json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","trace_id":"00000000-0000-0000-0000-000000000001","timestamp_ms":1,"component":"mrc-understanding",
                "level":"error","code":code,"message":"safe","outcome":outcome,"request_id":"call-1"});
            let binary = fixture(&dir, &format!("IFS= read -r request\nprintf '%s\\n' '{}' >&2\nexit {exit}", record));
            let (_, out) = failed(&request(&binary, operation));
            assert_eq!(out["code"], "dependency_diagnostics_invalid", "{operation}/{exit}/{outcome}");
            assert_eq!(out["outcome"], "failed");
            assert_eq!(out.get("settlement").is_some(), operation == "understanding_publish");
        }
    }
}

#[test]
fn contradictory_cancellation_keeps_acknowledged_publication_as_partial_evidence() {
    let dir = TempDir::new().unwrap();
    let record = json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","trace_id":"00000000-0000-0000-0000-000000000001","timestamp_ms":1,"component":"mrc-understanding",
        "level":"error","code":"cancelled","message":"safe","outcome":"cancelled","request_id":"call-1"});
    let binary = fixture(&dir, &format!("IFS= read -r request\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{}' >&2\nexit 2",
        completed_record(), record));
    let (product, out) = failed(&request(&binary, "understanding_publish"));
    assert_eq!(out["code"], "dependency_diagnostics_invalid");
    assert_eq!(out["outcome"], "failed");
    assert_eq!(out["settlement"], "uncertain");
    assert_eq!(product["result"]["understanding"]["revision"], 1);
}

fn not_running(pid: i32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(v) => v.rsplit_once(") ").unwrap().1.starts_with('Z'),
        Err(_) => true,
    }
}
#[test]
fn timeout_and_signal_stop_owned_children_without_retries() {
    for cancellation in [false, true] {
        let dir = TempDir::new().unwrap(); let pids = dir.path().join("pids");
        let binary = fixture(&dir, &format!("IFS= read -r request\ntrap '' TERM\n/bin/sleep 30 &\necho $$ $! > '{}'\nwait", pids.display()));
        let mut v = request(&binary, if cancellation { "understanding_publish" } else { "understanding_current" });
        v["config"]["timeout_seconds"] = json!(1);
        let (v,_gate)=support::bound(&v);
        let start = Instant::now();
        let mut child = Command::new(TOOL).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        writeln!(child.stdin.take().unwrap(), "{v}").unwrap();
        let ready = Instant::now() + Duration::from_secs(2);
        while !pids.exists() { assert!(Instant::now() < ready); thread::sleep(Duration::from_millis(10)); }
        if cancellation { assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0); }
        let out = child.wait_with_output().unwrap(); assert_eq!(out.status.code(), Some(1));
        let reply: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(reply["code"], if cancellation { "cancelled" } else { "runtime_gate_failed" });
        assert_eq!(reply["outcome"], "failed");
        assert!(reply.get("settlement").is_some());
        assert!(start.elapsed() < Duration::from_secs(4));
        let ids: Vec<i32> = fs::read_to_string(&pids).unwrap().split_whitespace().map(|s| s.parse().unwrap()).collect();
        for pid in ids {
            let until = Instant::now() + Duration::from_secs(1);
            while !not_running(pid) { assert!(Instant::now() < until, "owned child {pid} survived"); thread::sleep(Duration::from_millis(10)); }
        }
    }
}
#[test]
fn framing_failures_are_sessions_not_operations() {
    for bytes in [b"".as_slice(), b"{}".as_slice()] { assert_eq!(raw(bytes).status.code(), Some(2)); }
    assert_eq!(raw(&vec![b'x'; 1_048_577]).status.code(), Some(2));
    let out = raw(b"{bad}\n"); assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"], "invalid_request");
}
#[test]
#[ignore = "requires explicitly built MRC_UNDERSTANDING_BINARY; no sibling build or store import"]
fn real_publication_current_conflict_and_protected_fields() {
    let binary = std::env::var("MRC_UNDERSTANDING_BINARY").expect("explicit Understanding binary");
    assert!(std::path::Path::new(&binary).is_absolute());
    let dir = TempDir::new().unwrap(); let db = dir.path().join("understanding.sqlite");
    let init = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"database_init","input":{},"config":{"database_path":db}});
    let mut store = Command::new(&binary).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    writeln!(store.stdin.take().unwrap(), "{init}").unwrap();
    let out = store.wait_with_output().unwrap(); assert!(out.status.success());
    assert!(serde_json::from_slice::<Value>(&out.stdout).unwrap().get("status").is_none());
    let mut current = request(&binary, "understanding_current"); current["config"]["database_path"] = json!(db);
    assert!(invoke(&current)["result"]["understanding"].is_null());
    let mut publish = request(&binary, "understanding_publish"); publish["config"]["database_path"] = json!(db);
    let first = invoke(&publish); assert!(first.get("status").is_none());
    let record = &first["result"]["understanding"];
    assert_eq!(record["revision"], 1); assert_eq!(record["coverage"], publish["config"]["coverage"]);
    assert_eq!(record["scope_id"], "scope"); assert!(record["id"].as_str().is_some());
    assert_eq!(invoke(&current)["result"]["understanding"], *record);
    assert_eq!(failed(&publish).1["code"], "conflict");
    let mut injected = publish.clone(); injected["input"]["scope_id"] = json!("other");
    assert_eq!(failed(&injected).1["code"], "invalid_request");
    publish["config"]["expected_revision"] = json!(1); publish["input"]["content"] = json!("second synthesis");
    assert_eq!(invoke(&publish)["result"]["understanding"]["revision"], 2);
    current["config"]["scope_id"] = json!("other"); assert!(invoke(&current)["result"]["understanding"].is_null());
}
#[test]
fn output_limit_and_acknowledged_publication_survive_session_failure() {
    let dir = TempDir::new().unwrap();
    let large = dir.path().join("oversized"); fs::write(&large, vec![b'x'; 16_777_218]).unwrap();
    let binary = fixture(&dir, &format!("IFS= read -r request\n/bin/cat '{}'", large.display()));
    let (_, out) = failed(&request(&binary, "understanding_publish"));
    assert_eq!(out["code"], "runtime_gate_failed"); assert_eq!(out["settlement"], "uncertain");
    fs::write(dir.path().join("reply"), format!("{}\n", completed_record())).unwrap();
    let binary = fixture(&dir, &format!("IFS= read -r request\n/bin/cat '{}'\n/bin/sleep 30", dir.path().join("reply").display()));
    let mut v = request(&binary, "understanding_publish"); v["config"]["timeout_seconds"] = json!(1);
    let (product, out) = failed(&v);
    assert_eq!(out["outcome"], "failed"); assert_eq!(out["code"], "runtime_gate_failed");
    assert_eq!(product["result"]["understanding"]["revision"], 1);
    assert_eq!(product["result"]["understanding"]["coverage"], v["config"]["coverage"]);
    assert_eq!(out["settlement"],"uncertain");
}
#[test]
fn unreaped_leader_exit_does_not_leave_pipe_holding_descendant_or_kill_unrelated_child() {
    let dir = TempDir::new().unwrap(); let pidfile = dir.path().join("descendant");
    let binary = fixture(&dir, &format!("IFS= read -r request\n/bin/sleep 30 &\necho $! > '{}'\nexit 0", pidfile.display()));
    let mut unrelated = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let mut v = request(&binary, "understanding_current"); v["config"]["timeout_seconds"] = json!(1);
    let (_, out) = failed(&v);
    assert_eq!(out["code"], "runtime_gate_failed");
    assert!(unrelated.try_wait().unwrap().is_none()); unrelated.kill().unwrap(); unrelated.wait().unwrap();
    let pid: i32 = fs::read_to_string(pidfile).unwrap().trim().parse().unwrap();
    let until = Instant::now() + Duration::from_secs(1);
    while !not_running(pid) { assert!(Instant::now() < until); thread::sleep(Duration::from_millis(10)); }
}

#[test]
fn wrong_trace_products_and_errors_are_not_confirmed_cancellation() {
    let dir=TempDir::new().unwrap();
    let mut product=completed_record();
    product["trace_id"]=json!("00000000-0000-0000-0000-000000000002");
    let binary=reply_fixture(&dir,&product,0);
    let (_,record)=failed(&request(&binary,"understanding_publish"));
    assert_eq!(record["code"],"dependency_response_invalid");
    assert_eq!(record["trace_id"],"00000000-0000-0000-0000-000000000001");
    assert!(record["timestamp_ms"].as_i64().unwrap()>0);
    let error=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","component":"mrc-understanding","level":"error","code":"cancelled","message":"cancelled","outcome":"cancelled","request_id":"call-1","trace_id":"00000000-0000-0000-0000-000000000002","timestamp_ms":1});
    let binary=fixture(&dir,&format!("IFS= read -r request\nprintf '%s\\n' '{}' >&2\nexit 1",error));
    let (_,record)=failed(&request(&binary,"understanding_publish"));
    assert_eq!(record["code"],"dependency_diagnostics_invalid");
    assert_eq!(record["outcome"],"failed");
    assert_eq!(record["settlement"],"uncertain");
    let mut matching_error=error;
    matching_error["trace_id"]=json!("00000000-0000-0000-0000-000000000001");
    let binary=fixture(&dir,&format!("IFS= read -r request\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{}' >&2\nexit 1",product,matching_error));
    let (_,record)=failed(&request(&binary,"understanding_publish"));
    assert_eq!(record["code"],"dependency_response_invalid");
    assert_eq!(record["outcome"],"failed");
}
