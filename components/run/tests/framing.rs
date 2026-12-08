use protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Run Entry framing through its built executable, without provider inference.
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
const RUN: &str = env!("CARGO_BIN_EXE_mrc-run");
fn invoke(bytes: &[u8]) -> std::process::Output {
    let mut child = Command::new(RUN)
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let _ = input.write_all(bytes); // Oversize admission may close the pipe early.
    drop(input);
    child.wait_with_output().unwrap()
}
fn request(dir: &TempDir) -> Value {
    json!({"trace_id":"12345678-1234-4234-8234-123456789abc","protocol":"mrc-component","version":1,"operation":"run", "request_id":"framing-test",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"fixture"}}]},"config":{
            "credentials":{"type":"snapshot","access_token":"transient-fixture","expires_at":0},"settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"/usr/bin/python3","args":["-c",format!("import json,sys,pathlib; r=json.loads(sys.stdin.buffer.readline()); pathlib.Path({:?}).touch(); print(json.dumps({{'trace_id':r['trace_id'],'protocol':'mrc-component','version':1,'request_id':r['request_id'],'result':{{'result_complete':True,'turn':{{'text':'ok','calls':[],'continuation':{{}}}}}}}}))",dir.path().join("called").to_str().unwrap())]},
            "execute_endpoint":{"command":"/not-invoked"}}})
}
#[test]
fn settlement_emits_owner_elapsed_time_and_preserves_outcome() {
    use std::{io::Read, os::unix::net::UnixListener};
    for expected in ["completed", "failed"] {
        let dir = TempDir::new().unwrap();
        let socket = dir.path().join("settlement.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut r = request(&dir);
        if expected == "completed" {
            let script = r["config"]["turn_endpoint"]["args"][1].as_str().unwrap();
            r["config"]["turn_endpoint"]["args"][1] = json!(format!("import time; time.sleep(0.12); {script}"));
        } else {
            r["config"]["turn_endpoint"]["command"] = json!("/no-such-mrc-fixture");
        }
        r["output_targets"] = json!([{"id":"settlement","socket_path":socket,
            "select":{"kinds":["lifecycle"],"components":["mrc-run"],"surfaces":["lifecycle"]}}]);
        let started = Instant::now();
        let out = invoke(format!("{r}\n").as_bytes());
        let wall_ms = started.elapsed().as_millis();
        assert_eq!(out.status.success(), expected == "completed", "{out:?}");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut connection = loop {
            match listener.accept() {
                Ok((connection, _)) => break connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "missing settlement connection");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("{error}"),
            }
        };
        connection.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut bytes = String::new();
        connection.read_to_string(&mut bytes).unwrap();
        let records = bytes.lines().map(|line| serde_json::from_str::<protocol::output::Record>(line).unwrap()).collect::<Vec<_>>();
        assert_eq!(records.len(), 1);
        let value = &records[0].values[""];
        assert_eq!(value["event"], "settled");
        assert_eq!(value["status"], expected);
        let elapsed = value["elapsed_ms"].as_u64().expect("numeric owner duration");
        assert!(u128::from(elapsed) <= wall_ms);
        if expected == "completed" { assert!(elapsed >= 100, "provider delay must be included"); }
        assert!(!value.to_string().contains("<finished"));
    }
}

#[test]
fn newline_starts_and_finishes_without_eof() {
    let dir = TempDir::new().unwrap();
    let mut child = Command::new(RUN)
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}", request(&dir)).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > end {
            child.kill().unwrap();
            panic!("Run waited for EOF");
        }
        thread::sleep(Duration::from_millis(5));
    }
    let out = child.wait_with_output().unwrap();
    drop(input);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("called").exists());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["result_complete"],
        true
    );
}
#[test]
fn complete_bad_request_is_distinct_from_incomplete_frame() {
    let out = invoke(b"{broken}\n");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        error_test::terminal(&out.stderr).unwrap()["code"],
        "input_invalid"
    );
    for bytes in [b"".as_slice(), b"{}", b"{broken}"] {
        let out = invoke(bytes);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"],"input_incomplete");
    }
}
#[test]
fn bound_is_enforced_before_effects_and_exact_bound_is_accepted() {
    let dir = TempDir::new().unwrap();
    let mut frame = request(&dir).to_string().into_bytes();
    frame.resize(mrc_run::contract::INPUT_LIMIT, b' ');
    frame.push(b'\n');
    let out = invoke(&frame);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::remove_file(dir.path().join("called")).unwrap();
    frame.insert(frame.len() - 1, b' ');
    let out = invoke(&frame);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"],"input_limit");
    assert!(!dir.path().join("called").exists());
}
#[test]
fn envelope_missing_values_duplicates_and_old_form_are_rejected_without_effects() {
    let dir = TempDir::new().unwrap();
    let original = request(&dir);
    for key in ["protocol", "version", "operation", "input", "config"] {
        let mut value = original.clone();
        value.as_object_mut().unwrap().remove(key);
        let out = invoke(format!("{value}\n").as_bytes());
        assert_eq!(
            error_test::terminal(&out.stderr).unwrap()["code"],
            "input_invalid"
        );
    }
    let mut old = original["config"].clone();
    old["version"] = json!(1);
    old["history"] = json!([]);
    for value in [
        old,
        json!({"trace_id":"12345678-1234-4234-8234-123456789abc","protocol":"mrc-component","version":1,"operation":"run","input":{"history":[],"items":[]},"config":{}}),
    ] {
        let out = invoke(format!("{value}\n").as_bytes());
        assert_eq!(
            error_test::terminal(&out.stderr).unwrap()["code"],
            "input_invalid"
        );
    }
    for id in [json!(""), json!("界".repeat(86)), Value::Null] {
        let mut value = original.clone();
        value["request_id"] = id;
        let out = invoke(format!("{value}\n").as_bytes());
        assert_eq!(
            error_test::terminal(&out.stderr).unwrap()["code"],
            "input_invalid"
        );
    }
    let duplicate = original
        .to_string()
        .replace("\"config\":{", "\"config\":{},\"config\":{");
    let out = invoke(format!("{duplicate}\n").as_bytes());
    assert_eq!(
        error_test::terminal(&out.stderr).unwrap()["code"],
        "input_invalid"
    );
    assert!(!dir.path().join("called").exists());
}
#[test]
fn only_explicit_supported_cli_modes_are_accepted() {
    for args in [
        vec![],
        vec!["invoke", "--stream"],
        vec!["invoke", "--help"],
        vec!["--observation-socket-path", "/tmp/socket"],
        vec!["run"],
    ] {
        let out = Command::new(RUN)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn rejection_does_not_trust_unadmitted_correlation() {
    for (id, expected) in [
        (json!("correlation"), Some("correlation")),
        (json!(""), None),
        (json!("界".repeat(86)), None),
    ] {
        let value = json!({"trace_id":"12345678-1234-4234-8234-123456789abc","protocol":"mrc-component","version":1,"operation":"run","input":{},"config":{},"request_id":id});
        let out = invoke(format!("{value}\n").as_bytes());
        assert_eq!(out.status.code(),Some(2));
        assert!(out.stdout.is_empty());
        let response: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(response["protocol"], "mrc-message");
        assert_eq!(response["outcome"], "rejected");
        let _=expected;assert!(response.get("request_id").is_none());
        assert_eq!(response["code"], "input_invalid");
        assert!(response.get("result").is_none());
        assert!(response.get("settlement").is_none());
    }
    let out = invoke(b"{\"request_id\":\"one\",\"request_id\":\"two\"}\n");
    assert_eq!(out.status.code(),Some(2));
        assert!(out.stdout.is_empty());
    let response: Value = error_test::terminal(&out.stderr).unwrap();
    assert!(response.get("request_id").is_none());
}

#[test]
fn explicitly_requested_oversized_evidence_is_a_bounded_limit() {
    let dir=TempDir::new().unwrap();let mut r=request(&dir);
    r["input"]["history"]=json!([{"type":"message","message":{"role":"user","content":"i".repeat(14_000_000)}}]);
    r["config"]["turn_endpoint"]["args"]=json!(["-c","import json,sys; r=json.loads(sys.stdin.buffer.readline()); print(json.dumps(dict(trace_id=r['trace_id'],protocol='mrc-component',version=1,request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text='a'*12_000_000,calls=[],continuation={'retained':'c'*1_000_000})))))"]);
    // The same execution succeeds normally: bulky diagnostics are not completion data.
    let compact=invoke(format!("{r}\n").as_bytes());
    assert_eq!(compact.status.code(),Some(0),"{}",String::from_utf8_lossy(&compact.stderr));
    let product:Value=serde_json::from_slice(&compact.stdout).unwrap();
    assert_eq!(product["result"]["result_complete"],true);
    assert_eq!(product["result"]["texts"][0].as_str().unwrap().len(),12_000_000);
    assert!(product["result"].get("evidence").is_none());
    r["config"]["include_evidence"]=json!(true);
    let out=invoke(format!("{r}\n").as_bytes());assert_eq!(out.status.code(),Some(1));
    assert!(out.stdout.len()<=mrc_run::contract::OUTPUT_LIMIT+1);
    let product:Value=serde_json::from_slice(&out.stdout).unwrap();let record:Value=error_test::terminal(&out.stderr).unwrap();
    assert_eq!(record["outcome"],"limit");assert_eq!(record["code"],"response_limit");
    assert_eq!(product["result"]["result_complete"],false);assert_eq!(product["result"]["history_complete"],false);
    assert_eq!(product["result"]["turns"],1);assert_eq!(product["result"]["tool_calls_completed"],0);
    assert_eq!(product["request_id"],"framing-test");
    for key in ["history","texts","artifacts","interaction_items"] {assert!(product["result"].get(key).is_none());}
}

#[test]
fn unusable_stdout_is_a_session_failure_not_delivered_success() {
    let dir=TempDir::new().unwrap();
    let mut child=Command::new(RUN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    child.stdin.take().unwrap().write_all(format!("{}\n",request(&dir)).as_bytes()).unwrap();
    let out=child.wait_with_output().unwrap();assert_eq!(out.status.code(),Some(3));
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["outcome"],"delivery_failed");
}

#[test]
fn duplicate_keys_in_opaque_request_content_are_rejected_before_effects() {
    for history in [
        r#"[{"type":"continuation","continuation":{"nested":[{"a":1,"\u0061":2}]}}]"#,
        r#"[{"type":"tool_result","id":"one","output":{"a":1,"a":2}}]"#,
    ] {
        let dir = TempDir::new().unwrap();
        let raw = request(&dir).to_string().replace("\"history\":[]", &format!("\"history\":{history}"));
        let out = invoke(format!("{raw}\n").as_bytes());
        assert_eq!(out.status.code(),Some(2));
        let response: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(response["code"], "input_invalid");
        assert!(!dir.path().join("called").exists());
    }
}

#[test]
fn diagnostic_projections_reference_reports_and_unavailable_sockets_are_optional() {
    use std::io::Read;
    use std::os::unix::net::UnixListener;
    let dir=TempDir::new().unwrap();let path=dir.path().join("errors.sock");
    let listener=UnixListener::bind(&path).unwrap();
    let mut r=request(&dir);
    r["config"]["turn_endpoint"]["command"]=json!("/missing/selected-turn");
    select_output(&mut r,"error_socket",&(path),&["error","warning"]);
    let out=invoke(format!("{r}\n").as_bytes());assert_eq!(out.status.code(),Some(1));
    listener.set_nonblocking(true).unwrap();
    let (mut socket,_)=listener.accept().unwrap();socket.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut copy=vec![];socket.read_to_end(&mut copy).unwrap();error_test::assert_projections(&socket_payloads(&copy),&out.stderr);
    let record=socket_payloads(&copy).remove(0);
    assert_eq!(record["request_id"],"framing-test");assert_eq!(record["outcome"],"failed");
    assert!(!String::from_utf8_lossy(&copy).contains("transient-fixture"));
    drop(listener);std::fs::remove_file(&path).unwrap();
    select_output(&mut r,"observation",&(dir.path().join("absent-observer.sock")),&["diagnostic"]);
    let out=invoke(format!("{r}\n").as_bytes());assert_eq!(out.status.code(),Some(1));
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"],record["code"]);
    r["config"]["turn_endpoint"]=request(&dir)["config"]["turn_endpoint"].clone();
    let out=invoke(format!("{r}\n").as_bytes());assert_eq!(out.status.code(),Some(0));assert!(out.stderr.is_empty());
}

#[test]
fn malformed_shared_settings_reject_without_panicking_or_invoking_dependencies() {
    for choice in [json!({"function":"bad-name"}), json!({"function":"exec","extra":true}),
        json!({"allowed":{"mode":"auto","tools":[]}}),
        json!({"allowed":{"mode":"auto","tools":["exec","exec"]}}), json!(null)] {
        let dir = TempDir::new().unwrap();
        let mut value = request(&dir);
        value["config"]["settings"]["tool_choice"] = choice;
        let out = invoke(format!("{value}\n").as_bytes());
        assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(out.stdout.is_empty());
        assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"], "input_invalid");
        assert!(!dir.path().join("called").exists());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("transient-fixture"));
    }
}

#[test]
fn trace_admission_rejects_before_effects_and_preserves_valid_rejection_context() {
    let dir=TempDir::new().unwrap();
    for trace in [None,Some(json!("invalid")),Some(json!("12345678-1234-4234-8234-123456789abc"))] {
        let mut r=request(&dir);
        r.as_object_mut().unwrap().remove("trace_id");
        if let Some(trace)=&trace {r["trace_id"]=trace.clone();}
        r["operation"]=json!("unknown");
        let out=invoke(format!("{r}\n").as_bytes());assert_eq!(out.status.code(),Some(2));
        let record: protocol::report::Report=protocol::codec::decode(&out.stderr,4097).unwrap();
        let value=serde_json::to_value(record).unwrap();assert!(value["timestamp_ms"].as_i64().unwrap()>0);
        assert!(value.get("trace_id").is_none());
        assert!(!dir.path().join("called").exists());
    }
}

#[test]
fn turn_trace_mismatch_cannot_establish_success_or_cancellation() {
    for channel in ["product","error","both"] {
        let dir=TempDir::new().unwrap();let mut r=request(&dir);r["config"]["include_evidence"]=json!(true);
        r["config"]["turn_endpoint"]["args"]=json!(["-c",format!(r#"import json,sys
r=json.loads(sys.stdin.buffer.readline())
wrong='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
if {channel:?}=='product':
 print(json.dumps(dict(trace_id=wrong,protocol='mrc-component',version=1,request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text='bad',calls=[],continuation={{}})))))
else:
 if {channel:?}=='both':print(json.dumps(dict(trace_id=r['trace_id'],protocol='mrc-component',version=1,request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text='received',calls=[],continuation={{}})))))
 print(json.dumps(dict(trace_id=wrong,timestamp_ms=1,protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',component='mrc-turn',request_id=r['request_id'],level='error',code='cancelled',outcome='cancelled',message='Cancelled')),file=sys.stderr)
 sys.exit(1)
"#)]);
        let out=invoke(format!("{r}\n").as_bytes());assert_eq!(out.status.code(),Some(1));
        let error:Value=error_test::terminal(&out.stderr).unwrap();assert_eq!(error["code"],"turn_protocol_invalid");
        assert_eq!(error["outcome"],"failed");assert_eq!(error["settlement"],"uncertain");assert_eq!(error["trace_id"],r["trace_id"]);
        let product:Value=serde_json::from_slice(&out.stdout).unwrap();assert_eq!(product["trace_id"],r["trace_id"]);assert_eq!(product["result"]["result_complete"],false);
        if channel=="both" {assert_eq!(product["result"]["evidence"]["model_responses"][0]["product"]["result"]["turn"]["text"],"received");}
    }
}

#[test]
fn run_observations_use_the_admitted_trace_and_real_timestamps() {
    use std::{os::unix::net::UnixListener,io::Read};
    let dir=TempDir::new().unwrap();let socket=dir.path().join("observation.sock");
    let listener=UnixListener::bind(&socket).unwrap();let mut r=request(&dir);
    r["output_targets"]=json!([{"id":"trace","socket_path":socket,"select":{"kinds":["data"],"components":["mrc-run"],"surfaces":["progress"]}}]);
    let out=invoke(format!("{r}\n").as_bytes());assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
    let (mut connection,_)=listener.accept().unwrap();connection.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut bytes=String::new();connection.read_to_string(&mut bytes).unwrap();
    let records:Vec<_>=bytes.lines().map(|line|protocol::codec::decode::<protocol::output::Record>(line.as_bytes(),65536).unwrap()).collect();
    assert!(!records.is_empty());assert!(records.iter().all(|record|json!(record.trace_id)==r["trace_id"]&&record.target_id=="trace"));
}

#[test]
fn hosted_outputs_are_optional_and_handled_provider_failure_is_not_a_core_exit() {
    let dir=TempDir::new().unwrap();let mut r=request(&dir);
    r["result_delivery"]=json!("targets");
    r["output_targets"]=json!([{"id":"absent","socket_path":dir.path().join("absent.sock"),"select":{"kinds":["result","error","lifecycle"],"components":[]}}]);
    let out=invoke(format!("{r}\n").as_bytes());assert!(out.status.success());assert!(out.stdout.is_empty());
    r["config"]["turn_endpoint"]["args"]=json!(["-c",r#"import json,sys
r=json.loads(sys.stdin.readline())
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=False,provider_error=dict(code='insufficient_quota')))))
sys.exit(0)
"#]);
    let out=invoke(format!("{r}\n").as_bytes());assert_eq!(out.status.code(),Some(0),"{}",String::from_utf8_lossy(&out.stderr));assert!(out.stdout.is_empty());
    let reports=error_test::headers(&out.stderr);assert_eq!(reports.len(),1);assert_eq!(reports[0]["disposition"],"observation");assert_eq!(reports[0]["code"],"provider_failed");
    r["config"]["turn_endpoint"]=json!({"command":"/mrc-missing-fixture"});
    let out=invoke(format!("{r}\n").as_bytes());assert!(!out.status.success());assert!(out.stdout.is_empty());
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}

fn message_lines(bytes:&[u8])->Vec<serde_json::Value> { std::str::from_utf8(bytes).unwrap().lines().map(|line|serde_json::from_str(line).unwrap()).collect() }
fn socket_payloads(bytes:&[u8])->Vec<serde_json::Value> {message_lines(bytes).into_iter().map(|record| {assert_eq!(record["protocol"],"mrc-output");record["values"][""].clone()}).collect()}
