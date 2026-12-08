use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Actual executable admission checks; no live provider or saved credentials.
use serde_json::{Value, json};
use std::{io::{Write, Read}, os::unix::net::UnixListener, process::{Command, Stdio}};
const TRACE: &str = "12345678-1234-4234-8234-123456789abc";
fn invoke(request: &Value) -> std::process::Output {
    invoke_bytes(&serde_json::to_vec(request).unwrap())
}
fn invoke_bytes(request: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-auth")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(request).unwrap(); input.write_all(b"\n").unwrap(); drop(input);
    child.wait_with_output().unwrap()
}
fn request(effect: &std::path::Path) -> Value {
    let _ = effect;
    json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"trace-check",
        "operation":"status", "input":json!({}),"config":json!({"directory":effect})})
}
fn record(output: &std::process::Output) -> Value {
    let value: Value = error_test::terminal(&output.stderr).unwrap();
    let _: mrc_discovery_protocol::report::Report = mrc_discovery_protocol::codec::decode(&output.stderr, 8192).unwrap();
    assert!(value["timestamp_ms"].as_i64().unwrap() > 0);
    value
}
#[test]
fn rejection_never_invents_trace_or_performs_owner_effects() {
    let dir = tempfile::tempdir().unwrap(); let effect = dir.path().join("effect");
    let path = dir.path().join("forbidden.sock"); let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    for invalid in [None, Some(json!(null)), Some(json!("not-a-uuid"))] {
        let mut value = request(&effect);
        value["output_targets"] = json!([{"id":"trace","socket_path":path,"select":{"kinds":["diagnostic"],"components":[]}}]);
        if let Some(invalid) = invalid { value["trace_id"] = invalid; }
        else { value.as_object_mut().unwrap().remove("trace_id"); }
        let output = invoke(&value);
        assert_eq!(output.status.code(), Some(2)); assert!(output.stdout.is_empty());
        assert!(record(&output).get("trace_id").is_none()); assert!(!effect.exists());
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
    let ambiguous = serde_json::to_string(&request(&effect)).unwrap().replacen("{", &format!("{{\"trace_id\":\"{TRACE}\","), 1);
    let output = invoke_bytes(ambiguous.as_bytes());
    assert_eq!(output.status.code(),Some(2)); assert!(record(&output).get("trace_id").is_none()); assert!(!effect.exists());
    let mut value = request(&effect); value["operation"] = json!("not-an-operation");
    let output = invoke(&value); assert_eq!(output.status.code(), Some(2));
    assert_eq!(record(&output)["trace_id"], TRACE); assert!(!effect.exists());
}
#[test]
fn admitted_product_and_observations_share_the_caller_trace() {
    let dir = tempfile::tempdir().unwrap(); let effect = dir.path().join("effect");
    let path = dir.path().join("observation.sock"); let listener = UnixListener::bind(&path).unwrap();
    let mut value = request(&effect); value["output_targets"] = json!([{"id":"trace","socket_path":path,"select":{"kinds":["diagnostic"],"components":[]}}]);
    let output = invoke(&value);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr)); assert!(output.stderr.is_empty());
    let product: mrc_discovery_protocol::component::Product<Value> = mrc_discovery_protocol::codec::decode(&output.stdout, 128*1024*1024).unwrap();
    assert_eq!(product.trace_id.to_string(), TRACE); assert_eq!(product.request_id.as_deref(),Some("trace-check"));
    listener.set_nonblocking(true).unwrap();
    let (mut stream, _) = listener.accept().expect("admitted observation connection");
    stream.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
    let mut bytes = String::new(); stream.read_to_string(&mut bytes).unwrap();
    let mut count = 0;
    for line in bytes.lines() {
        let value: Value = mrc_discovery_protocol::codec::decode_value(line.as_bytes(), 65536).unwrap();
        let _: mrc_discovery_protocol::output::Record = mrc_discovery_protocol::codec::decode(line.as_bytes(),65536).unwrap();
        assert_eq!(value["trace_id"], TRACE); assert_eq!(value["target_id"],"trace");
        count += 1;
    }
    assert!(count >= 1);
}

#[test]
fn discovery_retains_the_shared_correlation_contract() {
    let output = Command::new(env!("CARGO_BIN_EXE_mrc-auth" )).args(["describe","--json"]).output().unwrap();
    assert!(output.status.success()); assert!(output.stderr.is_empty());
    let discovery: mrc_discovery_protocol::Discovery = mrc_discovery_protocol::codec::decode(&output.stdout, 16*1024*1024).unwrap();
    for contract in discovery.contracts {
        if contract.invocation != ["invoke"] { continue; }
        let alternatives = contract.request.get("oneOf").and_then(Value::as_array)
            .map(|items| items.iter().collect::<Vec<_>>()).unwrap_or_else(|| vec![&contract.request]);
        for request in alternatives {
            assert!(request["properties"].get("trace_id").is_some());
            assert!(request["required"].as_array().unwrap().contains(&json!("trace_id")));
        }
        assert!(contract.response.unwrap()["properties"].get("trace_id").is_some());
        let stream = contract.execution.unwrap().messages.schema;
        let messages=error_test::header_schema(&stream);
        assert!(messages["properties"].get("timestamp_ms").is_some());
        assert!(messages["properties"].get("trace_id").is_some());
    }
}

#[test]
fn default_account_public_protocol_never_guesses() {
    let dir = tempfile::tempdir().unwrap();
    let base = json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"default_get","input":{},"config":{"directory":dir.path()}});
    let out = invoke(&base); assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"],json!({"default_account":null}));
    let mut select=base.clone(); select["operation"]=json!("default_set"); select["input"]=json!({"default_account":"missing"});
    let out=invoke(&select); assert_eq!(out.status.code(),Some(1)); assert_eq!(record(&out)["code"],"account_not_found");
    select["input"]=json!({"default_account":null}); let out=invoke(&select);assert!(out.status.success());
    select["input"]=json!({});let out=invoke(&select);assert_eq!(out.status.code(),Some(2));
}
