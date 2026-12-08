use protocol as error_test_wire;
#[path="../../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
mod support;
// Public executable channel checks, without sibling implementation imports.
use serde_json::{Value, json};
use std::{io::{Read, Write}, os::unix::net::UnixListener, process::{Command, Stdio}};
const BIN: &str = env!("CARGO_BIN_EXE_mrc-tool-understanding");
fn accept(listener: &UnixListener) -> std::os::unix::net::UnixStream {
    listener.set_nonblocking(true).unwrap();
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(3);
    loop {
        match listener.accept() {
            Ok((stream,_))=> {stream.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap(); return stream;},
            Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=> {
                assert!(std::time::Instant::now()<deadline,"selected channel did not connect");
                std::thread::sleep(std::time::Duration::from_millis(5));
            },
            Err(e)=>panic!("accept: {e}"),
        }
    }
}
fn failure_request() -> Value { json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"understanding_current","request_id":"correlation","input":{},"config":{"test_target_binary":"/missing-SECRET_SENTINEL","database_path":"/no-store","scope_id":"scope","timeout_seconds":1}}) }
fn invoke(request: &Value) -> std::process::Output {
    let (request,_gate)=support::bound(request);
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();
    child.wait_with_output().unwrap()
}
#[test]
fn diagnostic_projection_references_report_and_matches_observer_identity() {
    let dir=tempfile::tempdir().unwrap();
    for observation in [false,true] {
        let error_path=dir.path().join(if observation {"both-error"} else {"only-error"});
        let error_listener=UnixListener::bind(&error_path).unwrap();
        let observation_path=dir.path().join("observation");
        let observation_listener=observation.then(||UnixListener::bind(&observation_path).unwrap());
        let mut request=failure_request(); select_output(&mut request,"error_socket",&(error_path),&["error","warning"]);
        if observation {select_output(&mut request,"observation",&(observation_path),&["diagnostic"]);}
        let out=invoke(&request); assert_eq!(out.status.code(),Some(1));
        let mut bytes=Vec::new(); accept(&error_listener).read_to_end(&mut bytes).unwrap();
        error_test::assert_projections(&socket_payloads(&bytes),&out.stderr);
        let record=socket_payloads(&bytes)[0].clone();
        assert_eq!(record["component"],"mrc-tool-understanding"); assert_eq!(record["request_id"],"correlation");
        assert_eq!(record["code"],"runtime_gate_failed");
        assert_eq!(record["outcome"],"failed");
        if let Some(listener)=observation_listener {
            let mut observations=String::new(); accept(&listener).read_to_string(&mut observations).unwrap();
            let connected:Value=serde_json::from_str(observations.lines().next().unwrap()).unwrap();
            assert_eq!(record["instance_id"],connected["instance_id"]);
        }
        assert!(!String::from_utf8_lossy(&bytes).contains("SECRET_SENTINEL"));
    }
}
#[test]
fn unavailable_error_socket_does_not_change_product_outcome_or_correlation() {
    let dir=tempfile::tempdir().unwrap();
    let request=failure_request(); let baseline=invoke(&request);
    let mut configured=request.clone(); select_output(&mut configured,"error_socket",&(dir.path().join("absent")),&["error","warning"]);
    let out=invoke(&configured); assert_eq!(out.status.code(),baseline.status.code());
    assert_eq!(out.stdout,baseline.stdout);
    let record:Value=error_test::terminal(&out.stderr).unwrap();
    assert_eq!(record["code"],"runtime_gate_failed"); assert_eq!(record["request_id"],"correlation");
    for invalid in [Value::Null,json!({"socket_path":"relative"}),json!({"socket_path":"/tmp/a","extra":true})] {
        let mut bad=request.clone(); bad["error_socket"]=invalid;
        let rejected=invoke(&bad); assert_eq!(rejected.status.code(),Some(2)); assert!(rejected.stdout.is_empty());
        let record:Value=error_test::terminal(&rejected.stderr).unwrap(); assert_eq!(record["outcome"],"rejected");
    }
}
#[test]
fn static_delivery_failure_is_exit_three_and_structured() {
    for args in [vec!["describe","--json"],vec!["--help"],vec!["--version"]] {
        let mut child=Command::new(BIN).args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(child.stdout.take());
        let out=child.wait_with_output().unwrap(); assert_eq!(out.status.code(),Some(3));
        let record:Value=error_test::terminal(&out.stderr).unwrap(); assert_eq!(record["outcome"],"delivery_failed");
    }
}

#[test]
fn genuine_stdin_read_error_is_production_failure_not_input_rejection() {
    let directory=std::fs::File::open("/tmp").unwrap();
    let out=Command::new(BIN).arg("invoke").stdin(Stdio::from(directory)).stdout(Stdio::piped()).stderr(Stdio::piped()).output().unwrap();
    assert_eq!(out.status.code(),Some(1)); assert!(out.stdout.is_empty());
    let record:Value=error_test::terminal(&out.stderr).unwrap();
    assert_eq!(record["code"],"input_read_failed"); assert_eq!(record["outcome"],"failed");
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}

fn message_lines(bytes:&[u8])->Vec<serde_json::Value> { std::str::from_utf8(bytes).unwrap().lines().map(|line|serde_json::from_str(line).unwrap()).collect() }
fn socket_payloads(bytes:&[u8])->Vec<serde_json::Value> {message_lines(bytes).into_iter().map(|record| {assert_eq!(record["protocol"],"mrc-output");record["values"][""].clone()}).collect()}
