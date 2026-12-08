use protocol as error_test_wire;
#[path="../../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
mod support;
// Focused selected-storage boundary regressions; no sibling implementation imports.
use serde_json::{Value, json};
use std::{io::Write, os::unix::fs::PermissionsExt, process::{Command, Stdio}};
#[test]
fn rollback_uncertainty_is_preserved_without_republishing_dependency_records() {
    let discovery = Command::new(env!("CARGO_BIN_EXE_mrc-tool-understanding")).args(["describe","--json"]).output().unwrap();
    assert!(discovery.status.success());
    let discovery:Value=serde_json::from_slice(&discovery.stdout).unwrap();
    assert!(error_test::header_schema(&discovery["contracts"][0]["execution"]["messages"]["schema"])["properties"]["code"].get("enum").is_none());
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("storage");
    let record = json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{"transaction":"unconfirmed","publication":null},"disposition":"terminal","trace_id":"00000000-0000-0000-0000-000000000001","timestamp_ms":1,"component":"mrc-understanding",
        "level":"error","code":"rollback_unconfirmed","message":"Rollback unconfirmed",
        "outcome":"failed","settlement":"uncertain","request_id":"caller"});
    write_failure(&script,&record,1);
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let request = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"understanding_publish",
        "input":{"content":"SECRET_CONTENT"},"config":{"test_target_binary":script,
        "database_path":dir.path().join("store"),"scope_id":"scope","timeout_seconds":2,
        "expected_revision":0,"coverage":{"through_ordinal":0}},"request_id":"caller"});
    let (request,_gate)=support::bound(&request);
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-understanding")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let out = child.wait_with_output().unwrap(); assert_eq!(out.status.code(), Some(1));
    let message:Value = error_test::terminal(&out.stderr).unwrap();
    assert_eq!(message["component"], "mrc-tool-understanding");
    assert_eq!(message["code"], "rollback_unconfirmed");
    assert_eq!(message["settlement"], "uncertain");
    assert_eq!(message["request_id"], "caller");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_CONTENT"));
    if !out.stdout.is_empty() {
        let product:Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(product["result"]["result_complete"], false);
        for field in ["status","error","warnings","settlement"] { assert!(product.get(field).is_none()); }
    }
}

#[test]
fn missing_publication_receipt_does_not_copy_commit_claim_from_stderr() {
    let tool=env!("CARGO_BIN_EXE_mrc-tool-understanding");
    let dir=tempfile::tempdir().unwrap(); let script=dir.path().join("storage");
    let record=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{"transaction":"committed","publication":{"understanding_id":"published-id","revision":1}},"disposition":"terminal","trace_id":"00000000-0000-0000-0000-000000000001","timestamp_ms":1,"component":"mrc-understanding","level":"error",
        "code":"output_delivery_failed","message":"Product delivery failed","outcome":"delivery_failed","request_id":"caller"});
    write_failure(&script,&record,3);
    std::fs::set_permissions(&script,std::fs::Permissions::from_mode(0o700)).unwrap();
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"understanding_publish","request_id":"caller",
        "input":{"content":"SECRET_CONTENT"},"config":{"test_target_binary":script,"database_path":dir.path().join("store"),
        "scope_id":"scope","timeout_seconds":2,"expected_revision":0,"coverage":{"through_ordinal":0}}});
    let (request,_gate)=support::bound(&request);
    let mut child=Command::new(tool).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap(); let out=child.wait_with_output().unwrap();
    assert_eq!(out.status.code(),Some(1));
    let product:Value=serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(product["result"]["result_complete"],false);
    assert!(product["result"].get("transaction").is_none());
    assert!(product["result"].get("publication").is_none());
    let message:Value=error_test::terminal(&out.stderr).unwrap();
    assert_eq!(message["component"],"mrc-tool-understanding"); assert_eq!(message["outcome"],"failed");
    assert_eq!(message["causes"],json!([record["report_id"]]));
    assert!(message["dependencies"].as_array().unwrap().len()>=1);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_CONTENT"));
    let out=Command::new(tool).args(["describe","--json"]).output().unwrap();
    let discovery:Value=serde_json::from_slice(&out.stdout).unwrap();
    let partial=&discovery["contracts"][0]["response"]["properties"]["result"]["anyOf"][1];
    assert!(partial["properties"].get("transaction").is_some());
    assert!(partial["properties"].get("publication").is_some());
}

#[test]
fn discovery_declares_acknowledged_records_in_partial_products_and_actual_codes() {
    let out=Command::new(env!("CARGO_BIN_EXE_mrc-tool-understanding")).args(["describe","--json"]).output().unwrap();
    assert!(out.status.success());
    let discovery:Value=serde_json::from_slice(&out.stdout).unwrap();
    let contract=&discovery["contracts"][0];
    let partial=&contract["response"]["properties"]["result"]["anyOf"][1];
    assert_eq!(partial["properties"]["result_complete"]["const"],false);
    assert!(partial["properties"].get("understanding").is_some());
    assert_eq!(partial["additionalProperties"],false);
    let header=error_test::header_schema(&contract["execution"]["messages"]["schema"]);
    assert_eq!(header["additionalProperties"],false);
    assert!(header["properties"]["facts"].is_object());
    assert!(header["properties"]["code"].get("enum").is_none());
}

fn write_failure(path:&std::path::Path,header:&Value,exit:i32){
    let encoded=serde_json::to_string(&header.to_string()).unwrap();
    std::fs::write(path,format!("#!/usr/bin/python3\nimport sys,json\nr=json.load(sys.stdin)\nh=json.loads({encoded})\nh['request_id']=r['request_id']\nh['trace_id']=r['trace_id']\nprint(json.dumps(h),file=sys.stderr)\nsys.exit({exit})\n")).unwrap();
}
