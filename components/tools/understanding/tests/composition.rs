use protocol as error_test_wire;
#[path="../../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
mod support;
// Opt-in composition through independently built public executables only.
use serde_json::{Value, json};
use std::{io::Write, path::Path, process::{Command, Stdio}};
const TOOL: &str = env!("CARGO_BIN_EXE_mrc-tool-understanding");
fn selected(name: &str) -> String {
    let binary = std::env::var(name).expect("explicit built executable selection");
    assert!(Path::new(&binary).is_absolute());
    binary
}
fn request(protocol: &str, op: &str, input: Value, config: Value) -> Value {
    json!({"protocol":protocol,"version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":op,"input":input,"config":config,"request_id":"composition"})
}
fn invoke(binary: &str, v: Value) -> Value {
    let (v,_gate)=support::bound(&v);
    let mut child = Command::new(binary).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{v}").unwrap();
    let out = child.wait_with_output().unwrap();
    if !out.status.success() {
        assert!([Some(1),Some(2),Some(3)].contains(&out.status.code()));
        let record:Value=error_test::terminal(&out.stderr).unwrap();
        assert_eq!(record["trace_id"],v["trace_id"]);
        assert!(record["timestamp_ms"].as_i64().unwrap()>0);
        assert_eq!(record["protocol"],"mrc-message"); assert_eq!(record["request_id"],"composition");
        return record;
    }
    assert!(out.stderr.is_empty()); assert_eq!(out.stdout.last(), Some(&b'\n'));
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["protocol"], v["protocol"]); assert_eq!(reply["version"], 1);
    assert_eq!(reply["request_id"], "composition");
    assert_eq!(reply["trace_id"],v["trace_id"]);
    reply
}
fn completed(binary: &str, v: Value) -> Value {
    let reply = invoke(binary, v);
    assert!(reply.get("status").is_none(), "{reply}");
    assert!(reply.get("error").is_none());
    assert!(reply.get("settlement").is_none());
    reply["result"].clone()
}
#[test]
#[ignore = "requires explicit MRC_EXECUTE_BINARY and MRC_UNDERSTANDING_BINARY; public executables only"]
fn execute_hands_off_trusted_publication_bindings_and_preserves_rejection() {
    let execute=selected("MRC_EXECUTE_BINARY"); let store=selected("MRC_UNDERSTANDING_BINARY");
    let dir=tempfile::tempdir().unwrap(); let database=dir.path().join("understanding.sqlite");
    completed(&store,request("mrc-component","database_init",json!({}),json!({"database_path":database})));
    let gate=support::Gate::new(&store);
    let mut config=json!({"paths":[TOOL],"timeout_seconds":2,"runtime":{"gate_sockets":{"understanding":gate.socket}}});
    let described=completed(&execute,request("mrc-component","describe",json!({}),config.clone()));
    assert_eq!(described["discovery"]["descriptions"][0]["name"],"understanding_publish");
    config["tool_config"]=json!({TOOL:{"database_path":database,"scope_id":"scope", "coverage":{"through_ordinal":0},"expected_revision":0,"timeout_seconds":2}});
    let input=json!({"calls":[{"id":"publish-1","name":"understanding_publish","arguments":{"content":"synthetic synthesis"}}]});
    let batch=completed(&execute,request("mrc-component","execute",input.clone(),config.clone()));
    let record=&batch["batch"]["results"][0]["response"]["result"]["understanding"];
    assert_eq!(record["scope_id"],"scope"); assert_eq!(record["revision"],1);
    assert_eq!(record["coverage"],json!({"through_ordinal":0,"through_interaction_id":null}));
    // Model input cannot override caller-pinned scope. Execute retains structured
    // failure evidence and stops the batch rather than producing a failed envelope.
    let mut bad=input.clone(); bad["calls"][0]["arguments"]["scope_id"]=json!("other");
    let v=request("mrc-component","execute",bad,config);
    let mut child=Command::new(&execute).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{v}").unwrap(); let out=child.wait_with_output().unwrap();
    assert_eq!(out.status.code(),Some(1));
    let product:Value=serde_json::from_slice(&out.stdout).unwrap();
    let call=&product["result"]["batch"]["results"][0];
    assert_eq!(call["exchange"]["process"]["settled"],true);
    assert_eq!(call["failure"]["code"],"tool_response_invalid");
    assert_eq!(call["exchange"]["process"]["exit_code"],2);
    assert!(call["response"].is_null());
    let mut unsupported=json!({"paths":[TOOL]}); unsupported["scope_id"]=json!("scope");
    let rejected=invoke(&execute,request("mrc-component","execute",input,unsupported));
    assert_eq!(rejected["code"],"input_invalid"); assert_eq!(rejected["outcome"],"rejected");
}
#[test]
#[ignore = "requires explicit MRC_STATE_BINARY and MRC_UNDERSTANDING_BINARY; temporary public stores only"]
fn fixed_state_boundary_publication_and_failed_updates_preserve_revisions() {
    let state = selected("MRC_STATE_BINARY");
    let store = selected("MRC_UNDERSTANDING_BINARY");
    let dir = tempfile::tempdir().unwrap();
    let state_config = json!({"database_path":dir.path().join("state.sqlite")});
    let store_config = json!({"database_path":dir.path().join("understanding.sqlite")});
    completed(&state, request("mrc-component", "database_init", json!({}), state_config.clone()));
    completed(&store, request("mrc-component", "database_init", json!({}), store_config.clone()));
    let record = |content: &str| json!({"scope_id":"scope","input":content,"execution":{},"settlement":{"outcome":"completed","conversation":[{"kind":"message","role":"assistant","content":content}],"response":content}});
    let first_history = completed(&state, request("mrc-component", "interaction_record", record("observed first evidence"), state_config.clone()))["interaction"].clone();
    let history_input = json!({"scope_id":"scope","after_ordinal":0,"through_ordinal":first_history["ordinal"],"limit":1});
    let fixed = completed(&state, request("mrc-component", "history_read", history_input.clone(), state_config.clone()));
    assert_eq!(fixed["entries"], json!([first_history]));
    assert!(fixed["next_after_ordinal"].is_null());
    assert_eq!(fixed["entries"][0]["lifecycle"], "settled");
    // Newer evidence exists but was not part of this synthetic caller's input.
    completed(&state, request("mrc-component", "interaction_record", record("unseen newer evidence"), state_config.clone()));
    assert_eq!(completed(&state, request("mrc-component", "history_read", history_input, state_config)), fixed);
    let coverage = json!({"through_ordinal":fixed["through_ordinal"],"through_interaction_id":fixed["entries"][0]["id"]});
    let current_config = json!({"test_target_binary":store,"database_path":store_config["database_path"],"scope_id":"scope","timeout_seconds":2});
    let current = || completed(TOOL, request("mrc-component", "understanding_current", json!({}), current_config.clone()))["understanding"].clone();
    let revisions = || completed(&store, request("mrc-component", "list", json!({"scope_id":"scope","understanding_type":"consolidation","after_revision":0,"limit":10}), store_config.clone()));
    assert!(current().is_null());
    let mut publication_config = current_config.clone();
    publication_config["coverage"] = coverage.clone();
    publication_config["expected_revision"] = json!(0);
    let mut publish = request("mrc-component", "understanding_publish", json!({"content":"Synthetic consolidation of first evidence only"}), publication_config);
    let first = completed(TOOL, publish.clone())["understanding"].clone();
    assert_eq!(first["scope_id"], "scope"); assert_eq!(first["revision"], 1);
    assert_eq!(first["coverage"], coverage); assert_eq!(first["content"], publish["input"]["content"]);
    assert!(!first["id"].as_str().unwrap().is_empty());
    assert_eq!(current(), first);
    let before = revisions();
    assert_eq!(before["understandings"], json!([first]));
    assert!(before["next_after_revision"].is_null());
    // Stale guard, model override, malformed boundary and regressing coverage.
    let mut overridden = publish.clone(); overridden["input"]["coverage"] = json!({"through_ordinal":2});
    let mut malformed = publish.clone(); malformed["config"]["coverage"] = json!({"through_ordinal":1});
    let mut regressing = publish.clone(); regressing["config"]["expected_revision"] = json!(1); regressing["config"]["coverage"] = json!({"through_ordinal":0});
    for (attempt, code) in [(publish.clone(), "conflict"), (overridden, "invalid_request"), (malformed, "invalid_request"), (regressing, "conflict")] {
        let failed = invoke(TOOL, attempt);
        assert!(["failed","rejected"].contains(&failed["outcome"].as_str().unwrap())); assert_eq!(failed["code"], code);
        assert!(failed.get("settlement").is_none());
        assert_eq!(current(), first); assert_eq!(revisions(), before);
    }
    publish["config"]["expected_revision"] = json!(1);
    publish["input"]["content"] = json!("Revised synthesis of the same fixed prefix");
    let second = completed(TOOL, publish)["understanding"].clone();
    assert_eq!(second["revision"], 2); assert_eq!(second["coverage"], coverage);
    assert_ne!(second["id"], first["id"]); assert_eq!(current(), second);
    assert_eq!(revisions()["understandings"], json!([first, second]));
    assert_eq!(completed(&store, request("mrc-component", "get", json!({"understanding_id":first["id"]}), store_config))["understanding"], first);
}
