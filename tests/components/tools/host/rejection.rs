//! Valid envelopes preserve identity on argument rejection, without dispatching.
use protocol as error_test_wire;
#[path="../../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Output,Stdio}};

fn invoke(binary:&str,bytes:&[u8])->Output {
    let mut command=Command::new(binary);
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
fn request(client:bool)->Value {
    let host=json!({"host_socket_path":"/not-contacted.sock"});
    let config=if client {host.clone()} else {json!({"host":host,
        "runtime_gate":{"socket_path":"/not-contacted.sock","adapter_binary":"/bin/false"}})};
    json!({"protocol":"mrc-component","version":1,
        "trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"call-inspect",
        "operation":"activity_inspect","input":{},"config":config})
}
#[test]
fn operation_rejections_are_correlated_products_and_reports_in_both_entries() {
    for (binary,client) in [(env!("CARGO_BIN_EXE_mrc-tool-host"),false),(env!("CARGO_BIN_EXE_mrc-host-client"),true)] {
        for (op,input,reason) in [
            ("activity_inspect",json!({}),"explicit activity reference required"),
            ("activity_controls",json!({}),"explicit activity reference required"),
            ("activity_cancel",json!({}),"explicit activity reference required"),
            ("activity_list",json!({"limit":0}),"invalid page limit"),
            ("activity_steer",json!({}),"invalid steering input"),
            ("unknown_operation",json!({}),"unknown activity operation"),
        ] {
            let mut req=request(client);req["operation"]=json!(op);req["input"]=input;
            let out=invoke(binary,format!("{req}\n").as_bytes());
            assert_eq!(out.status.code(),Some(2),"{}",String::from_utf8_lossy(&out.stderr));
            let product:protocol::tools::Product=protocol::codec::decode(&out.stdout,1_048_576).unwrap();
            assert_eq!(product.trace_id.to_string(),req["trace_id"].as_str().unwrap());
            assert_eq!(product.request_id.as_deref(),Some("call-inspect"));
            assert_eq!(product.result["result_complete"],false);
            assert_eq!(product.result["error"]["code"],"invalid_request");
            let message = product.result["error"]["message"].as_str().unwrap();
            match op {
                "activity_steer" => {
                    assert!(message.starts_with("invalid steering input. Missing required field "));
                    assert!(["invocation_id", "submission_id", "text"].iter().any(|f| message.ends_with(&format!("{f}."))));
                }
                "activity_list" => assert_eq!(message, "invalid page limit. limit must be at least 1."),
                _ => assert_eq!(message,reason),
            }
            let report=error_test::terminal(&out.stderr).unwrap();
            assert_eq!(report["trace_id"],req["trace_id"]);
            assert_eq!(report["request_id"],req["request_id"]);
            assert_eq!(report["outcome"],"rejected");
            assert!(report.get("settlement").is_none());
        }
    }
}
#[test]
fn invalid_common_envelopes_do_not_establish_correlation_or_products() {
    for (binary,client) in [(env!("CARGO_BIN_EXE_mrc-tool-host"),false),(env!("CARGO_BIN_EXE_mrc-host-client"),true)] {
        for (field,value) in [("trace_id",json!("not-a-uuid")),("request_id",json!("")),
            ("version",json!(2)),("unexpected",json!(true))] {
            let mut req=request(client);req[field]=value;
            let out=invoke(binary,format!("{req}\n").as_bytes());
            assert_eq!(out.status.code(),Some(2));
            assert!(out.stdout.is_empty());
            let report=error_test::terminal(&out.stderr).unwrap();
            assert!(report.get("trace_id").is_none());
            assert!(report.get("request_id").is_none());
        }
        let req=request(client).to_string().replacen("\"input\":{}","\"input\":{},\"input\":{}",1);
        let out=invoke(binary,format!("{req}\n").as_bytes());
        assert_eq!(out.status.code(),Some(2));assert!(out.stdout.is_empty());
    }
}
