//! Operation rejection is a correlated result, not an invalid tool exchange.
use protocol as error_test_wire;
#[path="../../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Output,Stdio}};

fn invoke(bytes:&[u8])->Output {
    let mut command=Command::new(env!("CARGO_BIN_EXE_mrc-tool-setup"));
    command.arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (key,_) in std::env::vars_os() {
        if key.to_str().is_some_and(|s|s.starts_with("MRC_ERROR_")||s.starts_with("MRC_EMERGENCY_")) {
            command.env_remove(key);
        }
    }
    let mut child=command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}
fn request()->Value {
    json!({"protocol":"mrc-component","version":1,
        "trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"call-replace",
        "operation":"tool_profile_replace",
        "input":{"name":"runtime-management","expected_revision":"unchanged","document":{}},
        "config":{"runtime_gate":{"socket_path":"/not-contacted.sock","adapter_binary":"/bin/false"},
            "setup":{"directory":"/not-accessed/runtime","tool_directory":"/not-accessed/tools"}}})
}
#[test]
fn invalid_arguments_preserve_correlation_and_never_dispatch() {
    let mut req=request();
    req["input"]["unexpected"]=json!(true);
    let out=invoke(format!("{req}\n").as_bytes());
    assert_eq!(out.status.code(),Some(2),"{}",String::from_utf8_lossy(&out.stderr));
    let product:protocol::tools::Product=protocol::codec::decode(&out.stdout,1_048_576).unwrap();
    assert_eq!(product.trace_id.to_string(),req["trace_id"].as_str().unwrap());
    assert_eq!(product.request_id.as_deref(),Some("call-replace"));
    assert_eq!(product.result["result_complete"],false);
    assert_eq!(product.result["error"]["code"],"invalid_request");
    let message = product.result["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("invalid replacement input. Unexpected field"));
    assert!(message.contains("expected_revision"));
    let report=error_test::terminal(&out.stderr).unwrap();
    assert_eq!(report["trace_id"],req["trace_id"]);
    assert_eq!(report["request_id"],req["request_id"]);
    assert_eq!(report["outcome"],"rejected");
    assert!(report.get("settlement").is_none());
}
#[test]
fn invalid_envelopes_do_not_establish_correlation() {
    for (field,value) in [("trace_id",json!("not-a-uuid")),("request_id",json!("")),
        ("version",json!(2)),("unexpected",json!(true))] {
        let mut req=request();req[field]=value;
        let out=invoke(format!("{req}\n").as_bytes());
        assert_eq!(out.status.code(),Some(2));assert!(out.stdout.is_empty());
        let report=error_test::terminal(&out.stderr).unwrap();
        assert!(report.get("trace_id").is_none());assert!(report.get("request_id").is_none());
    }
    let req=request().to_string().replacen("\"version\":1","\"version\":1,\"version\":1",1);
    let out=invoke(format!("{req}\n").as_bytes());
    assert_eq!(out.status.code(),Some(2));assert!(out.stdout.is_empty());
}
