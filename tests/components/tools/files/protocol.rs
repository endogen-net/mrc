use protocol as error_test_wire;
#[path="../../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Stdio},time::{Duration,Instant}};
use mrc_wire_files::tool_files as wire;
const BIN:&str=env!("CARGO_BIN_EXE_mrc-tool-files");
fn base()->Value {json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"describe_tools","input":{},"config":{}})}
fn raw(bytes:&[u8])->std::process::Output {
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let _=child.stdin.take().unwrap().write_all(bytes);
    child.wait_with_output().unwrap()
}
#[test]
fn discovery_is_valid_and_argument_errors_are_delivered_as_tool_results() {
    let out=Command::new(BIN).args(["describe","--json"]).output().unwrap();assert!(out.status.success());assert!(out.stderr.is_empty());
    let d:Value=serde_json::from_slice(&out.stdout).unwrap();
    let validator=jsonschema::validator_for(&protocol::schemas::discovery()).unwrap();
    assert!(validator.is_valid(&d),"{:?}",validator.iter_errors(&d).map(|e|e.to_string()).collect::<Vec<_>>());
    assert_eq!(d["contracts"].as_array().unwrap().len(),10);
    for contract in d["contracts"].as_array().unwrap() {
        jsonschema::validator_for(&contract["request"]).unwrap();jsonschema::validator_for(&contract["response"]).unwrap();
    }
    for (op,input) in [("write",json!({"path":"a","content":"b","mode":"replace"})),
        ("write",json!({"path":"a","content":"b","expected_sha256":"0".repeat(64)})),
        ("write",json!({"path":"a","content":"b","mode":"replace","expected_sha256":"0".repeat(66)})),
        ("read",json!({"path":"a","offset":0})),("read",json!({"path":"a","limit":201})),
        ("edit",json!({"path":"a","old_text":"","new_text":"x"})),
        ("read",json!({"path":"a\nb"})),("file_info",json!({"path":"a","extra":true})),
        ("find_files",json!({"path":".","pattern":"../*"})),
        ("find_files",json!({"path":".","pattern":"*","detailed":null})),
        ("list_dir",json!({"path":".","detailed":"true"})),
        ("search_text",json!({"path":".","query":"a\nb"})),
        ("search_text",json!({"path":".","query":"x","exclude":["/bad"]})),
        ("search_text",json!({"path":".","query":"x","result_mode":"unknown"})),
        ("search_text",json!({"path":".","query":"x","result_mode":"files","before_context":1})),
        ("search_text",json!({"path":".","query":"x","result_mode":"files","after_context":1}))] {
        let mut r=base();r["operation"]=op.into();r["input"]=input;r["config"]=json!({"cwd":"/tmp"});
        assert!(wire::Request::parse(r.clone()).is_err());
        assert!(!jsonschema::validator_for(&wire::request_schema(op)).unwrap().is_valid(&r),"{r}");
        let out=raw(format!("{r}\n").as_bytes());assert!(out.status.success());assert!(out.stderr.is_empty());
        let product:Value=serde_json::from_slice(&out.stdout).unwrap();
        assert!(jsonschema::validator_for(&wire::response_schema(op)).unwrap().is_valid(&product),"{product}");
        assert_eq!(product["result"]["is_error"],true);
        assert_eq!(product["result"]["error"]["code"],"invalid_request");
        assert_eq!(product["result"]["effects"]["applied"],json!([]));
    }
    for (field,value) in [
        ("version",json!(2)),("trace_id",json!("bad")),("operation",json!("unknown")),
        ("input",json!(null)),("config",json!({"cwd":"relative"})),
        ("config",json!({"cwd":"/tmp","unexpected":true})),("request_id",json!("")),
    ] {
        let mut r=base();r["operation"]=json!("read");r["input"]=json!({"path":"a"});r["config"]=json!({"cwd":"/tmp"});r[field]=value;
        let out=raw(format!("{r}\n").as_bytes());assert_eq!(out.status.code(),Some(2),"{r}");
        if field == "operation" || field == "config" {
            let product: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(product["trace_id"], r["trace_id"]);
            assert_eq!(product["request_id"], r["request_id"]);
            assert_eq!(product["result"]["is_error"], true);
            assert_eq!(product["result"]["error"]["code"], "invalid_request");
            assert_eq!(product["result"]["effects"]["applied"], json!([]));
        } else {
            assert!(out.stdout.is_empty());
        }
    }
    for field in ["observation","error_socket"] {
        let mut r=base();r[field]=Value::Null;
        assert!(wire::Request::parse(r.clone()).is_err());assert_eq!(raw(format!("{r}\n").as_bytes()).status.code(),Some(2));
    }
    let duplicate=base().to_string().replacen("{","{\"version\":1,",1);
    assert_eq!(raw(format!("{duplicate}\n").as_bytes()).status.code(),Some(2));
    assert_eq!(raw(base().to_string().as_bytes()).status.code(),Some(2));
    assert_eq!(Command::new(BIN).args(["invoke","--stream"]).output().unwrap().status.code(),Some(2));
}
#[test]
fn newline_starts_one_request_without_waiting_for_eof_and_optional_channels_can_be_absent() {
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin=child.stdin.take().unwrap();
    let mut r=base();
    select_output(&mut r,"observation",&("/definitely-absent-mrc-observer"),&["diagnostic"]);select_output(&mut r,"error_socket",&("/definitely-absent-mrc-errors"),&["error","warning"]);
    writeln!(stdin,"{r}").unwrap();
    let deadline=Instant::now()+Duration::from_secs(3);
    while child.try_wait().unwrap().is_none() {assert!(Instant::now()<deadline,"tool waited for stdin EOF");std::thread::sleep(Duration::from_millis(10));}
    drop(stdin);let out=child.wait_with_output().unwrap();assert!(out.status.success());
    // Missing optional Output must not fail the exchange, but loss is observable.
    let reports=error_test::headers(&out.stderr);assert!(!reports.is_empty());
    for report in reports {
        assert_eq!(report["code"],"output_delivery_degraded");
        assert_eq!(report["level"],"warning");assert_eq!(report["disposition"],"observation");
    }
    assert_eq!(out.stdout.iter().filter(|b|**b==b'\n').count(),1);
}
#[test]
fn signal_during_admission_is_structured_cancellation() {
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // Give the fresh executable time to install its handler while stdin stays open.
    // /proc PIDs need not match child IDs in a PID-namespaced test runner.
    std::thread::sleep(Duration::from_millis(100));
    assert!(child.try_wait().unwrap().is_none());
    assert_eq!(unsafe{libc::kill(child.id() as i32,libc::SIGTERM)},0);
    let out=child.wait_with_output().unwrap();assert_eq!(out.status.code(),Some(1));
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["outcome"],"cancelled");
}
#[test]
fn broken_stdout_reports_delivery_failure_after_preserving_the_actual_write() {
    let d=tempfile::tempdir().unwrap();
    let mut r=base();r["operation"]="write".into();r["input"]=json!({"path":"published","content":"effect"});r["config"]=json!({"cwd":d.path()});
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    writeln!(child.stdin.take().unwrap(),"{r}").unwrap();
    let out=child.wait_with_output().unwrap();assert_eq!(out.status.code(),Some(3));
    assert_eq!(std::fs::read_to_string(d.path().join("published")).unwrap(),"effect");
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"],"output_delivery_failed");
}

#[test]
fn broken_cwd_configuration_remains_an_operational_failure() {
    let d=tempfile::tempdir().unwrap();
    let mut request=base();request["operation"]=json!("list_dir");
    request["input"]=json!({"path":"."});request["config"]=json!({"cwd":d.path().join("absent")});
    let out=raw(format!("{request}\n").as_bytes());assert_eq!(out.status.code(),Some(1));
    let product:Value=serde_json::from_slice(&out.stdout).unwrap();
    let error:Value=error_test::terminal(&out.stderr).unwrap();
    assert_eq!(product["result"]["result_complete"],false);
    assert!(product["result"].get("is_error").is_none());
    assert_eq!(error["code"],"file_not_found");
    assert_eq!(error["level"],"error");
}

#[test]
fn rejected_inputs_identify_only_relevant_constraints() {
    for (name, args, wanted) in [
        ("list_dir", json!({}), "path"),
        ("read", json!({"path":"x","limit":201}), "limit"),
        ("list_dir", json!({"path":"x","detailed":"private"}), "detailed"),
        ("read", json!({"path":"å".repeat(2050)}), "4096 UTF-8 bytes"),
        ("apply_patch", json!({"input":"private","expected":[{"path":"x","sha256":"private"}]}),
            "expected[0].sha256"),
    ] {
        let mut r = base();
        r["operation"] = json!(name);
        r["input"] = args;
        r["config"] = json!({"cwd":"/tmp"});
        let out = raw(format!("{r}\n").as_bytes());
        assert!(out.status.success());
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        let err = &reply["result"]["error"];
        assert_eq!(err["code"], "invalid_request");
        let text = err["message"].as_str().unwrap();
        assert!(text.contains(wanted), "{text}");
        assert!(!text.contains("private"));
        assert_eq!(text.contains("64 lowercase hexadecimal"), name == "apply_patch");
        assert_eq!(reply["result"]["effects"]["applied"],json!([]));
    }
}

#[test]
fn malformed_hash_returns_correlated_error_without_touching_the_file() {
    let d=tempfile::tempdir().unwrap();let target=d.path().join("kept");std::fs::write(&target,"original").unwrap();
    let mut r=base();r["operation"]=json!("write");r["request_id"]=json!("bad-hash");
    r["config"]=json!({"cwd":d.path()});
    r["input"]=json!({"path":"kept","content":"replacement","mode":"replace","expected_sha256":"a".repeat(66)});
    let out=raw(format!("{r}\n").as_bytes());assert!(out.status.success());assert!(out.stderr.is_empty());
    let product:Value=serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(product["trace_id"],r["trace_id"]);assert_eq!(product["request_id"],"bad-hash");
    assert_eq!(product["result"]["is_error"],true);assert_eq!(product["result"]["error"]["code"],"invalid_request");
    assert!(product["result"]["error"]["message"].as_str().unwrap().contains("64 lowercase hexadecimal"));
    assert_eq!(product["result"]["effects"]["applied"],json!([]));
    assert_eq!(std::fs::read_to_string(target).unwrap(),"original");
}

#[test]
fn handled_rejections_publish_warnings_but_broken_runtime_stays_error() {
    use std::{io::Read,os::unix::net::UnixListener};
    let d=tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("kept"),"original\n").unwrap();
    for (index,(op,input,broken_cwd,code)) in [
        ("read",json!({"path":"absent"}),false,"file_not_found"),
        ("edit",json!({"path":"kept","old_text":"not present","new_text":"x"}),false,"edit_not_found"),
        ("apply_patch",json!({"input":"*** Begin Patch\n*** Update File: kept\n@@\n-not present\n+replacement\n*** End Patch"}),false,"invalid_patch"),
        ("search_text",json!({"path":"kept","query":"[","mode":"regex"}),false,"invalid_request"),
        // Same file_not_found code, but this is broken configured infrastructure.
        ("read",json!({"path":"kept"}),true,"file_not_found"),
    ].into_iter().enumerate() {
        let path=d.path().join(format!("reports-{index}"));
        let listener=UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut r=base();r["operation"]=json!(op);r["input"]=input;r["request_id"]=json!("severity-test");
        r["config"]=json!({"cwd":if broken_cwd {d.path().join("missing-cwd")} else {d.path().to_path_buf()}});
        select_output(&mut r,"reports",&path,&["warning","error"]);
        let out=raw(format!("{r}\n").as_bytes());
        assert_eq!(out.status.code(),Some(if broken_cwd {1} else {0}));
        let product:Value=serde_json::from_slice(&out.stdout).unwrap();
        if !broken_cwd {
            assert_eq!(product["result"]["is_error"],true);
            assert_eq!(product["result"]["error"]["code"],code);
            assert_eq!(product["result"]["effects"]["applied"],json!([]));
        }
        let level=if broken_cwd {"error"} else {"warning"};
        let headers=error_test::headers(&out.stderr);
        assert!(!headers.is_empty());
        for header in &headers {
            assert_eq!(header["level"],level);assert_eq!(header["code"],code);
            assert_eq!(header["trace_id"],r["trace_id"]);assert_eq!(header["request_id"],r["request_id"]);
            if !broken_cwd {assert_eq!(header["disposition"],"observation");assert!(header.get("outcome").is_none());}
        }
        let (mut stream,_)=listener.accept().expect("selected severity channel connected");
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut text=String::new();stream.read_to_string(&mut text).unwrap();
        let frames:Vec<Value>=text.lines().map(|line|serde_json::from_str(line).unwrap()).collect();
        assert_eq!(frames.len(),headers.len(),"{text}");
        for frame in frames {
            assert_eq!(frame["kind"],level);
            assert_eq!(frame["values"][""]["level"],level);
            assert_eq!(frame["values"][""]["code"],code);
        }
        assert_eq!(std::fs::read_to_string(d.path().join("kept")).unwrap(),"original\n");
    }
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}
