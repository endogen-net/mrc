use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::net::UnixListener,
    process::{Command, Stdio},
    time::Duration,
};

fn request(op: &str) -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":op,"config":{},"input":{"template":{"version":1,"id":"empty","root":{"kind":"sequence","id":"root","steps":[]}},"bindings":{}}})
}
fn invoke(input: &Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-flow"))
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
        .write_all(format!("{input}\n").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    if output.status.success() {assert!(output.stderr.is_empty());serde_json::from_slice(&output.stdout).unwrap()}
    else {let record:Value=error_test::terminal(&output.stderr).unwrap();assert_eq!(record["protocol"],"mrc-message");
        if output.stdout.is_empty() {assert_eq!(output.status.code(),Some(2));record}
        else {assert_eq!(output.status.code(),Some(1));let product:Value=serde_json::from_slice(&output.stdout).unwrap();assert_eq!(product["result"]["result_complete"],false);product}}

}
#[test]
fn discovery_without_input_or_effects() {
    let output = Command::new(env!("CARGO_BIN_EXE_mrc-flow"))
        .args(["describe", "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    let discovery: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(discovery["discovery_version"], 2);
    assert_eq!(discovery["component"]["id"], "mrc-flow");
    assert!(discovery["contracts"][0]["request"]["$defs"]["Template"].is_object());
}
#[test]
fn validation_execution_and_rejections() {
    assert_eq!(invoke(&request("validate"))["result"]["valid"], true);
    assert_eq!(
        invoke(&request("execute"))["result"]["outcome"],
        "completed"
    );
    let mut bad = request("validate");
    bad["unexpected"] = json!(true);
    assert_eq!(invoke(&bad)["protocol"], "mrc-message");
    let mut bad = request("execute");
    bad["input"]["template"]["version"] = json!(2);
    assert_eq!(invoke(&bad)["code"], "invalid_request");
}
#[test]
fn execute_through_selected_executable_and_report_failure() {
    for (status, exit, expected) in [("final", 0, "completed"), ("failed", 1, "failed")] {
        let reply=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","result":{"result_complete":status=="final","run_id":"00000000000000000000000000000000","texts":["answer"],"turns":1,"tool_calls_completed":0}});
        let record=if status=="final"{Value::Null}else{json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","timestamp_ms":1,"trace_id":"12345678-1234-4234-8234-123456789abc","component":"mrc-run","level":"error","code":"provider_failed","message":"Failure","outcome":"failed"})};
        let mut input = request("execute");
        input["input"]["template"]["root"] = json!({"kind":"operation","id":"draft","op":"run","request":{"type":"literal","value":{"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run","input":{},"config":{}}}});
        input["config"]["run_endpoint"]=json!({"command":"/usr/bin/python3","args":["-c","import json,sys\nr=json.load(sys.stdin);p=json.loads(sys.argv[1]);p['request_id']=r['request_id'];print(json.dumps(p));e=json.loads(sys.argv[2])\nif e is not None: e['request_id']=r['request_id'];print(json.dumps(e),file=sys.stderr)\nsys.exit(int(sys.argv[3]))",reply.to_string(),record.to_string(),exit.to_string()]});
        input["config"]["credentials"] = json!({"access_token":"test-secret","expires_at":9999999999u64});
        let output = invoke(&input);
        assert_eq!(output["result"]["outcome"], expected);
        assert!(!output.to_string().contains("test-secret"));
    }
}
#[test]
fn observation_is_safe_and_optional() {
    let path = std::env::temp_dir().join(format!("flow-{}.sock", uuid::Uuid::new_v4()));
    let listener = UnixListener::bind(&path).unwrap();
    let mut input = request("execute");
    select_output(&mut input,"observation",&(path),&["diagnostic"]);
    input["input"]["bindings"] = json!({"private":"secret-marker"});
    assert_eq!(invoke(&input)["result"]["outcome"], "completed");
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    let records: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["kind"], "diagnostic");
    assert_eq!(records[1]["values"][""]["event"], "completed");
    assert!(!text.contains("secret-marker"));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(invoke(&input)["result"]["outcome"], "completed");
    input["output_targets"][0]["socket_path"] = json!("relative.sock");
    assert_eq!(invoke(&input)["protocol"], "mrc-message");
}

#[test]
fn cancellation_settles_the_active_execution_without_replay() {
    for signal in ["-INT","-TERM"] {
    let marker = std::env::temp_dir().join(format!("flow-{}.started", uuid::Uuid::new_v4()));
    let mut input = request("execute");
    input["input"]["template"]["root"] = json!({"kind":"operation","id":"draft","op":"run","request":{"type":"literal","value":{"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run","input":{},"config":{}}}});
    input["config"]["run_endpoint"] = json!({"command":"/bin/sh","args":["-c",format!("cat >/dev/null; echo started >> '{}'; exec sleep 30",marker.display())]});
    input["config"]["credentials"] = json!({"access_token":"test-secret","expires_at":9999999999u64});
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-flow"))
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
        .write_all(format!("{input}\n").as_bytes())
        .unwrap();
    for _ in 0..200 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(marker.exists());
    assert!(
        Command::new("/bin/kill")
            .args([signal, &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    for _ in 0..200 {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
        panic!("Flow cancellation did not settle");
    }
    let output = child.wait_with_output().unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(),Some(1));
    let record:Value=error_test::terminal(&output.stderr).unwrap();
    assert_eq!(record["outcome"],"failed"); assert_eq!(record["settlement"],"uncertain");
    assert_eq!(result["result"]["outcome"], "cancelled");
    assert_eq!(result["result"]["invocations"], 1);
    assert_eq!(result["result"]["effects_uncertain"], true);
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "started\n");
    std::fs::remove_file(marker).unwrap();
    }
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}
