//! Executable-only composition; no sibling implementation imports.
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Stdio},path::Path};
fn invoke(bin:&str,protocol:&str,db:&Path,op:&str,input:Value)->Value {
    let mut child=Command::new(bin).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let request=json!({"protocol":protocol,"version":1,"trace_id":"11111111-1111-4111-8111-111111111111","request_id":uuid::Uuid::new_v4().to_string(),"operation":op,"input":input,"config":{"database_path":db}});
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();
    let output=child.wait_with_output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    let reply:Value=serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["protocol"],protocol);assert!(reply.get("status").is_none(),"{reply}");
    reply["result"].clone()
}
#[test]
#[ignore="select independently built State and Policy executables with MRC_STATE_TEST_EXECUTABLE and MRC_POLICY_TEST_EXECUTABLE"]
fn scope_composes_policy_understanding_and_newer_history() {
    let state_bin=std::env::var("MRC_STATE_TEST_EXECUTABLE").unwrap();
    let policy_bin=std::env::var("MRC_POLICY_TEST_EXECUTABLE").unwrap();
    let understanding_bin=env!("CARGO_BIN_EXE_mrc-understanding");
    let dir=tempfile::tempdir().unwrap();
    let state_db=dir.path().join("history.sqlite");let policy_db=dir.path().join("policy.sqlite");let understanding_db=dir.path().join("understanding.sqlite");
    invoke(&state_bin,"mrc-component",&state_db,"database_init",json!({}));
    invoke(&policy_bin,"mrc-component",&policy_db,"database_init",json!({}));
    invoke(understanding_bin,"mrc-component",&understanding_db,"database_init",json!({}));
    let scope="standalone-scope-no-workspace";
    let mut recorded=Vec::new();
    for content in ["first","newer"] {
        recorded.push(invoke(&state_bin,"mrc-component",&state_db,"interaction_record",json!({"scope_id":scope,"expected_history_head":recorded.len(),"input":content,"execution":{},"settlement":{"outcome":"completed","response":content,"conversation":[{"kind":"message","role":"assistant","content":content}]}}))["interaction"].clone());
    }
    invoke(&policy_bin,"mrc-component",&policy_db,"document_put",json!({"document_id":"policy","expected_revision":0,"title":"Policy","content":"Governed instruction"}));
    invoke(understanding_bin,"mrc-component",&understanding_db,"publish",json!({"scope_id":scope,"understanding_type":"consolidation","expected_revision":0,"content":"Current understanding of first","coverage":{"through_ordinal":recorded[0]["ordinal"],"through_interaction_id":recorded[0]["id"]}}));
    let understanding=invoke(understanding_bin,"mrc-component",&understanding_db,"current",json!({"scope_id":scope,"understanding_type":"consolidation"}))["understanding"].clone();
    let policy=invoke(&policy_bin,"mrc-component",&policy_db,"document_get",json!({"document_id":"policy","revision":1}));
    let history=invoke(&state_bin,"mrc-component",&state_db,"history_read",json!({"scope_id":scope,"after_ordinal":understanding["coverage"]["through_ordinal"],"limit":10}));
    assert_eq!(policy["document"]["content"],"Governed instruction");
    assert_eq!(understanding["content"],"Current understanding of first");
    assert_eq!(history["entries"],json!([recorded[1]]));
    assert!(history["next_after_ordinal"].is_null());
}
