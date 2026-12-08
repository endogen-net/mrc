//! History-only Context uses built State through its public protocol.
mod support;
use support::*;
use serde_json::{Value, json};

fn state(source: &Value, operation: &str, input: Value) -> Value {
    machine(source["endpoint"]["command"].as_str().unwrap(), &["invoke".into()],
        &json!({"protocol":"mrc-component","version":1,"trace_id":"11111111-1111-4111-8111-111111111111",
            "operation":operation,"input":input,"config":source["config"]}))
}

#[test]
#[ignore = "requires explicitly selected independently built State executable"]
fn state_only_replays_fixed_history_without_policy_or_understanding() {
    let directory = Directory::new();
    let command = std::env::var("MRC_CONTEXT_TEST_STATE").expect("select State executable");
    let source = source(&command, vec!["invoke".into()], &directory.0.join("state.sqlite"));
    assert!(state(&source, "database_init", json!({})).get("result").is_some());
    let mut build = request(&source);
    build["config"].as_object_mut().unwrap().remove("policy");
    build["config"].as_object_mut().unwrap().remove("understanding");
    build["config"]["history_page_size"] = json!(1);
    let result = context(&build);
    assert_eq!(result["result"]["sources"]["history"]["through_ordinal"], 0);
    assert_eq!(result["result"]["history"], json!([{"type":"message","message":{"role":"user","content":"current"}}]));
    for head in 0..2 {
        let recorded = state(&source, "interaction_record", json!({"scope_id":"scope","expected_history_head":head,
            "input":null,"execution":null,"settlement":{"outcome":"completed","conversation":[
                {"kind":"message","role":"user","content":format!("prompt {head}")},
                {"kind":"message","role":"assistant","content":format!("reply {head}")}],"response":null}}));
        assert!(recorded.get("result").is_some(), "{recorded}");
    }
    let before = state(&source, "history_read", json!({"scope_id":"scope","after_ordinal":0,"limit":100}));
    let result = context(&build);
    let prepared = &result["result"];
    assert_eq!(prepared["instructions"], "");
    assert!(prepared["sources"]["consolidation"].is_null());
    assert_eq!(prepared["sources"]["policies"], json!([]));
    assert_eq!(prepared["sources"]["history"]["through_ordinal"], 2);
    assert_eq!(prepared["sources"]["history"]["interactions"].as_array().unwrap().len(), 2);
    assert_eq!(prepared["history"], json!([
        {"type":"message","message":{"role":"user","content":"prompt 0"}},
        {"type":"message","message":{"role":"assistant","content":"reply 0"}},
        {"type":"message","message":{"role":"user","content":"prompt 1"}},
        {"type":"message","message":{"role":"assistant","content":"reply 1"}},
        {"type":"message","message":{"role":"user","content":"current"}}
    ]));
    assert_eq!(before, state(&source, "history_read", json!({"scope_id":"scope","after_ordinal":0,"limit":100})));
    // Pending evidence remains retained but does not block another prompt.
    let pending = state(&source, "interaction_record", json!({"scope_id":"scope","expected_history_head":2,"input":null,"execution":null}));
    assert!(pending.get("result").is_some());
    let interrupted = context(&build);
    assert_eq!(interrupted["result"]["sources"]["history"]["through_ordinal"], 3);
    assert_eq!(interrupted["result"]["history"], prepared["history"]);
    assert_eq!(interrupted["result"]["replay"]["excluded_interactions"][0]["reason"], "not_completed");
    // Context can prepare and State can record the next exchange with the earlier row still pending.
    let failed = state(&source, "interaction_record", json!({"scope_id":"scope","expected_history_head":3,
        "input":null,"execution":null,"settlement":{"outcome":"failed","conversation":[
            {"kind":"message","role":"user","content":"failed prompt"}],"response":null}}));
    assert!(failed.get("result").is_some(), "{failed}");
    let retained = state(&source, "history_read", json!({"scope_id":"scope","after_ordinal":0,"limit":100}));
    assert_eq!(retained["result"]["entries"][2], pending["result"]["interaction"]);
    let continued = context(&build);
    assert_eq!(continued["result"]["sources"]["history"]["through_ordinal"], 4);
    assert_eq!(continued["result"]["history"], prepared["history"]);
    assert_eq!(continued["result"]["replay"]["excluded_interactions"].as_array().unwrap().len(), 2);
    assert_eq!(retained, state(&source, "history_read", json!({"scope_id":"scope","after_ordinal":0,"limit":100})));
    // New recording uses the real head, including omitted records.
    assert!(state(&source, "interaction_record", json!({"scope_id":"scope","expected_history_head":4,
        "input":null,"execution":null,"settlement":{"outcome":"completed","conversation":[
            {"kind":"message","role":"user","content":"next prompt"},
            {"kind":"message","role":"assistant","content":"next reply"}],"response":null}})).get("result").is_some());
    let recovered = context(&build);
    assert_eq!(recovered["result"]["sources"]["history"]["through_ordinal"], 5);
    assert_eq!(recovered["result"]["history"][4]["message"]["content"], "next prompt");
    assert_eq!(recovered["result"]["history"][5]["message"]["content"], "next reply");
    build["input"]["policies"] = json!([{"document_id":"required","revision":1}]);
    assert_eq!(context(&build)["code"], "input_invalid");
    build["input"]["policies"] = json!([]);
    build["config"]["state"]["config"]["database_path"] = json!(directory.0.join("missing.sqlite"));
    assert_eq!(context(&build)["code"], "source_failed");
    assert!(!directory.0.join("missing.sqlite").exists());
}

#[test]
#[ignore = "requires explicitly selected independently built State executable"]
fn conversation_build_does_not_fetch_bulk_execution_receipts() {
    let directory=Directory::new();
    let command=std::env::var("MRC_CONTEXT_TEST_STATE").expect("select State executable");
    let source=source(&command,vec!["invoke".into()],&directory.0.join("state.sqlite"));
    assert!(state(&source,"database_init",json!({})).get("result").is_some());
    let mut ids=Vec::new();
    for head in 0..2 {
        let admitted=state(&source,"interaction_record",json!({"scope_id":"scope","expected_history_head":head,
            "input":[{"type":"message","message":{"role":"user","content":format!("prompt {head}")}}],"execution":null}));
        let id=admitted["result"]["interaction"]["id"].clone();
        assert!(id.is_string(),"{admitted}");
        let append=state(&source,"interaction_append",json!({"interaction_id":id,
            "expected_conversation_count":0,"expected_evidence_count":0,
            "conversation":[{"kind":"message","role":"user","content":format!("prompt {head}")}],
            "evidence":[{"source":"execute","data":{"capture":"x".repeat(1024*1024)}}],
            "completion":{"outcome":"completed","response":{"run_id":"00000000000000000000000000000000",
                "output_delivery":"not_attempted","summary":{"version":1,"status":"final","texts":["x".repeat(128*1024),format!("reply {head}")],
                    "turns":2,"tool_calls_completed":0,"error":null,"effects_uncertain":false}}}}));
        assert!(append.get("result").is_some(),"{append}");ids.push(id);
    }
    let mut build=request(&source);
    build["config"].as_object_mut().unwrap().remove("policy");
    build["config"].as_object_mut().unwrap().remove("understanding");
    build["config"]["history_projection"]=json!("conversation_v1");
    build["config"]["history_page_size"]=json!(1);
    // Far below one receipt, but comfortably above the requested history fields.
    build["config"]["max_source_bytes"]=json!(16384);
    let result=context(&build);assert!(result.get("result").is_some(),"{result}");
    assert_eq!(result["result"]["sources"]["history"]["through_ordinal"],2);
    assert_eq!(result["result"]["history"],json!([
        {"type":"message","message":{"role":"user","content":"prompt 0"}},
        {"type":"message","message":{"role":"assistant","content":"reply 0"}},
        {"type":"message","message":{"role":"user","content":"prompt 1"}},
        {"type":"message","message":{"role":"assistant","content":"reply 1"}},
        {"type":"message","message":{"role":"user","content":"current"}}
    ]));
    assert!(result["result"]["budget"]["source_bytes"].as_u64().unwrap()<16384);
    for id in ids {
        let retained=state(&source,"interaction_get",json!({"interaction_id":id}));
        assert_eq!(retained["result"]["interaction"]["evidence"][0]["data"]["capture"].as_str().unwrap().len(),1024*1024);
        assert_eq!(retained["result"]["interaction"]["response"]["summary"]["texts"][0].as_str().unwrap().len(),128*1024);
    }
}
