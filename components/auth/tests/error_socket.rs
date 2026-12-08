use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Local executable checks; no live authentication or credential acquisition.
use serde_json::{Value, json};
use std::{io::{Read, Write}, os::unix::net::UnixListener,
    process::{Command, Stdio}, time::Duration};
fn invoke(request: Value) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-auth")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    child.wait_with_output().unwrap()
}
#[test]
fn error_socket_is_independent_and_copies_only_constructed_records() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("errors.sock");
    let listener = UnixListener::bind(&path).unwrap(); listener.set_nonblocking(true).unwrap();
    let mut request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"credentials",
        "input":{"account_id":"missing"},"config":{"directory":directory.path().join("store")},
        "request_id":"auth-channels","output_targets":[{"id":"error_socket","socket_path":path,"select":{"kinds":["error","warning"],"components":[]}}]});
    let output = invoke(request.clone());
    assert_eq!(output.status.code(), Some(1)); assert!(output.stdout.is_empty());
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut copy = Vec::new(); stream.read_to_end(&mut copy).unwrap();
    error_test::assert_projections(&socket_payloads(&copy),&output.stderr);
    let record: Value = serde_json::from_slice(&copy).unwrap();
    assert_eq!(record["component"], "mrc-auth"); assert_eq!(record["request_id"], "auth-channels");
    assert_eq!(record["code"], "account_not_found"); assert_eq!(record["outcome"], "failed");
    select_output(&mut request,"error_socket",&(directory.path().join("absent.sock")),&["error","warning"]);
    select_output(&mut request,"observation",&(directory.path().join("absent-observer.sock")),&["diagnostic"]);
    let unavailable = invoke(request.clone());
    assert_eq!(unavailable.status.code(), output.status.code()); assert_eq!(unavailable.stdout, output.stdout);
    assert_eq!(error_test::terminal(&unavailable.stderr).unwrap()["code"], record["code"]);
    request["operation"] = json!("status"); request["input"] = json!({});
    let success = invoke(request);
    assert_eq!(success.status.code(), Some(0)); assert!(success.stderr.is_empty());
    assert_eq!(serde_json::from_slice::<Value>(&success.stdout).unwrap()["result"]["accounts"], json!([]));
}
#[test]
fn invalid_optional_channels_never_connect_or_create_storage() {
    let directory = tempfile::tempdir().unwrap(); let store = directory.path().join("unused-store");
    let path = directory.path().join("unused-errors.sock");
    let listener = UnixListener::bind(&path).unwrap(); listener.set_nonblocking(true).unwrap();
    for field in ["request_id", "observation", "error_socket"] {
        let mut request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"status","input":{},
            "config":{"directory":store},"request_id":"auth-channels","output_targets":[{"id":"error_socket","socket_path":path,"select":{"kinds":["error","warning"],"components":[]}}]});
        request[field] = Value::Null;
        let output = invoke(request); assert_eq!(output.status.code(), Some(2)); assert!(output.stdout.is_empty());
        let record: Value = error_test::terminal(&output.stderr).unwrap();
        if field == "request_id" { assert!(record.get("request_id").is_none()); }
        else { assert_eq!(record["request_id"], "auth-channels"); }
        assert!(!store.exists());
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}

fn message_lines(bytes:&[u8])->Vec<serde_json::Value> { std::str::from_utf8(bytes).unwrap().lines().map(|line|serde_json::from_str(line).unwrap()).collect() }
fn socket_payloads(bytes:&[u8])->Vec<serde_json::Value> {message_lines(bytes).into_iter().map(|record| {assert_eq!(record["protocol"],"mrc-output");record["values"][""].clone()}).collect()}
