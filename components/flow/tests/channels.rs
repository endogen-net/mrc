use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value,json};
use std::{io::{Read,Write},os::unix::net::UnixListener,process::{Command,Stdio},time::{Duration,Instant}};
fn request()->Value { json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"execute","input":{"template":{"version":1,"id":"empty","root":{"kind":"sequence","id":"root","steps":[]}},"bindings":{}},"config":{}}) }
fn invoke(input:&Value)->std::process::Output {
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{input}").unwrap(); child.wait_with_output().unwrap()
}
#[test]
fn newline_runs_without_eof_and_does_not_inspect_another_frame() {
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut input=child.stdin.take().unwrap();writeln!(input,"{}\nNOT JSON",request()).unwrap();
    let deadline=Instant::now()+Duration::from_secs(7);
    while child.try_wait().unwrap().is_none() {assert!(Instant::now()<deadline,"waited for EOF");std::thread::sleep(Duration::from_millis(10));}
    let output=child.wait_with_output().unwrap(); assert_eq!(output.status.code(),Some(0));drop(input);
}
#[test]
fn framing_cli_and_correlation_rejection() {
    for args in [vec![],vec!["invoke","--stream"]] {
        let output=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).args(args).output().unwrap();
        assert_eq!(output.status.code(),Some(2));assert!(output.stdout.is_empty());
        let record:Value=error_test::terminal(&output.stderr).unwrap();assert_eq!(record["outcome"],"rejected");
    }
    for frame in [b"".as_slice(),b"{}",b"not-json\n"] {
        let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(frame).unwrap();let output=child.wait_with_output().unwrap();
        assert_eq!(output.status.code(),Some(2));assert!(output.stdout.is_empty());
    }
    let mut input=request();input["request_id"]=json!("correlated");input["extra"]=json!("SECRET-MARKER");
    let output=invoke(&input);assert_eq!(output.status.code(),Some(2));
    let record:Value=error_test::terminal(&output.stderr).unwrap();assert!(record.get("request_id").is_none());assert!(!String::from_utf8_lossy(&output.stderr).contains("SECRET-MARKER"));
    for id in [Value::Null,json!(""),json!("x".repeat(257)),json!(3)] {
        input["request_id"]=id;let output=invoke(&input);assert_eq!(output.status.code(),Some(2));let record:Value=error_test::terminal(&output.stderr).unwrap();assert!(record.get("request_id").is_none());
    }
    for key in ["observation","error_socket"] {
        let mut input=request();input[key]=Value::Null;assert_eq!(invoke(&input).status.code(),Some(2));
        input[key]=json!({"socket_path":"relative"});assert_eq!(invoke(&input).status.code(),Some(2));
    }
}
#[test]
fn diagnostic_projection_references_owned_report_and_unavailability_is_nonfatal() {
    let path=std::env::temp_dir().join(format!("step8-{}.sock",uuid::Uuid::new_v4()));
    let listener=UnixListener::bind(&path).unwrap();listener.set_nonblocking(true).unwrap();
    let mut input=request();input["input"]["template"]["root"]=json!({"kind":"stop","id":"stop","outcome":"failed","reason":"SECRET-MARKER"});
    input["request_id"]=json!("error-copy");select_output(&mut input,"error_socket",&(path),&["error","warning"]);
    let output=invoke(&input);assert_eq!(output.status.code(),Some(1));
    let (mut stream,_)=listener.accept().unwrap();stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();let mut bytes=Vec::new();stream.read_to_end(&mut bytes).unwrap();
    error_test::assert_projections(&socket_payloads(&bytes),&output.stderr);let record:Value=serde_json::from_slice::<Value>(&bytes).unwrap()["values"][""].clone();assert_eq!(record["request_id"],"error-copy");
    assert!(!String::from_utf8_lossy(&bytes).contains("SECRET-MARKER"));
    drop(listener);std::fs::remove_file(&path).unwrap();
    assert_eq!(invoke(&input).status.code(),Some(1));
}
#[test]
fn broken_required_stderr_is_delivery_failure() {
    use std::os::{fd::OwnedFd,unix::net::UnixStream};
    let (writer,reader)=UnixStream::pair().unwrap();reader.shutdown(std::net::Shutdown::Both).unwrap();
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::from(OwnedFd::from(writer))).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{{}}").unwrap();
    assert_eq!(child.wait_with_output().unwrap().status.code(),Some(3));

}

#[test]
fn discovery_advertises_aligned_wire_and_owned_bounds() {
    let output=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).args(["describe","--json"]).output().unwrap();
    assert!(output.status.success());assert!(output.stderr.is_empty());
    let discovery:mrc_discovery_protocol::Discovery=serde_json::from_slice(&output.stdout).unwrap();
    let contract=&discovery.contracts[0];
    assert_eq!(contract.invocation,["invoke"]);assert_eq!(contract.transport,"stdin-json-line");
    let execution=contract.execution.as_ref().unwrap();assert_eq!(execution.exits.delivery_failure,3);
    assert!(execution.messages.streaming);assert_eq!(execution.messages.max_frame_bytes,65536);assert_eq!(execution.messages.max_evidence_chunk_bytes,32768);
    let schema=&contract.request;
    let schema=if schema["anyOf"].is_array() {&schema["anyOf"][0]}else{schema};
    let schema=if schema["oneOf"].is_array() {&schema["oneOf"][0]}else{schema};
    for field in ["protocol","version","operation","input","config"] {assert!(schema["required"].as_array().unwrap().contains(&json!(field)));}
    assert!(schema["properties"].get("output_targets").is_some());assert!(schema["properties"].get("result_delivery").is_some());
    assert_eq!(schema["additionalProperties"],false);
}
#[test]
fn successful_product_delivery_failure_is_not_completion() {
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());writeln!(child.stdin.take().unwrap(),"{}",request()).unwrap();
    let output=child.wait_with_output().unwrap();assert_eq!(output.status.code(),Some(3));
    let record:Value=error_test::terminal(&output.stderr).unwrap();assert_eq!(record["outcome"],"delivery_failed");assert_eq!(record["facts"]["result_complete"],true);
}
#[test]
fn success_does_not_connect_error_channel_and_echoes_valid_correlation() {
    let path=std::env::temp_dir().join(format!("step8-{}.sock",uuid::Uuid::new_v4()));let listener=UnixListener::bind(&path).unwrap();listener.set_nonblocking(true).unwrap();
    let mut input=request();select_output(&mut input,"error_socket",&(path),&["error","warning"]);input["request_id"]=json!("success-correlation");
    let output=invoke(&input);assert!(output.status.success());assert!(output.stderr.is_empty());
    let product:Value=serde_json::from_slice(&output.stdout).unwrap();assert_eq!(product["request_id"],"success-correlation");
    assert!(listener.accept().is_err());std::fs::remove_file(path).unwrap();
}

#[test]
fn required_stderr_backpressure_has_a_finite_delivery_budget() {
    use std::os::{fd::OwnedFd,unix::net::UnixStream};
    let (mut writer,_reader)=UnixStream::pair().unwrap();writer.set_nonblocking(true).unwrap();
    while writer.write(&[0u8;8192]).is_ok() {}
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::from(OwnedFd::from(writer))).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{{}}").unwrap();
    let deadline=Instant::now()+Duration::from_secs(7);
    while child.try_wait().unwrap().is_none() {assert!(Instant::now()<deadline,"unbounded record delivery");std::thread::sleep(Duration::from_millis(10));}
    assert_eq!(child.wait_with_output().unwrap().status.code(),Some(3));
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}

fn message_lines(bytes:&[u8])->Vec<serde_json::Value> { std::str::from_utf8(bytes).unwrap().lines().map(|line|serde_json::from_str(line).unwrap()).collect() }
fn socket_payloads(bytes:&[u8])->Vec<serde_json::Value> {message_lines(bytes).into_iter().map(|record| {assert_eq!(record["protocol"],"mrc-output");record["values"][""].clone()}).collect()}
