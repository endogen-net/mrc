use mrc_discovery_protocol::{codec, interfaces::{context, run}, validation::Validate};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn run_request() -> Value {
    json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"run",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},
        "config":{"credentials":{"type":"snapshot","access_token":"synthetic-token","expires_at":0},
            "settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"/not-present/turn","args":["invoke"]},
            "execute_endpoint":{"command":"/not-present/execute","args":["invoke"]}}})
}
fn context_request() -> Value {
    let source = json!({"endpoint":{"command":"chosen","args":["invoke"]},"config":{"database_path":"/not-present/store.db"}});
    json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"build",
        "input":{"scope_id":"scope","prompt":"hello","policies":[]},
        "config":{"state":source,"policy":source,"understanding":source,
            "replay_format":"openai_responses_v1","budget_bytes":4096}})
}
fn decode<T: DeserializeOwned + Validate>(value: &Value) -> Result<T, mrc_discovery_protocol::validation::Invalid> {
    codec::decode(&serde_json::to_vec(value).unwrap(), 65536)
}
fn round_trip<T: DeserializeOwned + Serialize + Validate>(request: T) -> Value {
    let bytes = codec::encode(&request, 65536).unwrap();
    let decoded: T = codec::decode(&bytes, 65536).unwrap();
    assert_eq!(serde_json::to_value(&request).unwrap(), serde_json::to_value(decoded).unwrap());
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn named_decoding_uses_admission_and_preserves_defaults() {
    let run_value = run_request();
    let run = decode::<run::Invocation>(&run_value).unwrap();
    assert_eq!(serde_json::to_value(run::parse(run_value).unwrap()).unwrap(), serde_json::to_value(&run).unwrap());
    // Expiry and executable existence are operational checks, not Wire admission.
    assert!(matches!(run.as_inner().config.credentials,run::CredentialSelection::Snapshot{expires_at:0,..}));
    let mut launcher = run_request();
    launcher["config"]["turn_endpoint"]["command"] = json!("chosen-turn");
    assert!(decode::<run::Invocation>(&launcher).is_ok());
    assert_eq!(run.as_inner().config.execution.max_turns, None);
    assert_eq!(run.as_inner().config.execution.max_tool_calls, None);
    let normalized = round_trip(run);
    assert!(normalized["config"].get("artifact").is_none());
    assert!(normalized["config"].get("recording").is_none());

    let context_value = context_request();
    let context = decode::<context::Invocation>(&context_value).unwrap();
    assert_eq!(serde_json::to_value(context::parse(context_value).unwrap()).unwrap(), serde_json::to_value(&context).unwrap());
    assert_eq!(context.as_inner().config.history_page_size, 100);
    round_trip(context);
}

#[test]
fn run_named_decode_rejects_operation_and_configuration_without_extra_call() {
    let mut normalized = serde_json::to_value(run::parse(run_request()).unwrap()).unwrap();
    normalized["config"]["max_turns"] = Value::Null;
    for (pointer, value) in [
        ("/operation", json!("build")), ("/version", json!(2)),
        ("/config/max_turns", json!(0)), ("/config/request_timeout_seconds", json!(-1)),
        ("/config/settings/model", json!("")),
        ("/config/turn_endpoint/command", json!("")),
    ] {
        let mut bad = normalized.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(run::parse(bad.clone()).is_err(), "parse: {pointer}");
        assert!(decode::<run::Invocation>(&bad).is_err(), "decode: {pointer}");
        assert!(serde_json::from_value::<run::Invocation>(bad).is_err(), "Serde: {pointer}");
    }
    for (key, value) in [("error_socket", Value::Null), ("request_id", json!("λ".repeat(129))), ("extra", json!(true))] {
        let mut bad = normalized.clone(); bad[key] = value;
        assert!(decode::<run::Invocation>(&bad).is_err(), "{key}");
    }
    let mut bad = normalized;
    bad["config"]["settings"]["tool_choice"] = json!({"allowed":{"mode":"auto","tools":[]}});
    assert!(decode::<run::Invocation>(&bad).is_err());
}

#[test]
fn context_named_decode_rejects_operation_and_configuration_without_extra_call() {
    let normalized = serde_json::to_value(context::parse(context_request()).unwrap()).unwrap();
    for (pointer, value) in [
        ("/operation", json!("run")), ("/version", json!(2)),
        ("/config/budget_bytes", json!(0)), ("/config/history_page_size", json!(0)),
        ("/config/replay_format", json!("unknown")), ("/input/scope_id", json!("")),
        ("/config/state/config/database_path", json!("relative.db")),
    ] {
        let mut bad = normalized.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(context::parse(bad.clone()).is_err(), "parse: {pointer}");
        assert!(decode::<context::Invocation>(&bad).is_err(), "decode: {pointer}");
        assert!(serde_json::from_value::<context::Invocation>(bad).is_err(), "Serde: {pointer}");
    }
    for (key, value) in [("observation", Value::Null), ("request_id", json!("λ".repeat(129))), ("extra", json!(true))] {
        let mut bad = normalized.clone(); bad[key] = value;
        assert!(decode::<context::Invocation>(&bad).is_err(), "{key}");
    }
    let mut bad = normalized;
    bad["input"]["policies"] = json!([{"document_id":"doc","revision":0}]);
    assert!(decode::<context::Invocation>(&bad).is_err());
}

#[test]
fn named_requests_keep_strict_document_and_size_checks() {
    let run_bytes = serde_json::to_vec(&run_request()).unwrap();
    assert!(codec::decode::<run::Invocation>(&run_bytes, run_bytes.len() - 1).is_err());
    let context_bytes = serde_json::to_vec(&context_request()).unwrap();
    assert!(codec::decode::<context::Invocation>(&context_bytes, context_bytes.len() - 1).is_err());
    let duplicate_run = String::from_utf8(run_bytes).unwrap().replace("\"model\":\"fixture\"", "\"model\":\"fixture\",\"model\":\"other\"");
    assert!(codec::decode::<run::Invocation>(duplicate_run.as_bytes(), 65536).is_err());
    let duplicate_context = String::from_utf8(context_bytes).unwrap().replace("\"scope_id\":\"scope\"", "\"scope_id\":\"scope\",\"scope_id\":\"other\"");
    assert!(codec::decode::<context::Invocation>(duplicate_context.as_bytes(), 65536).is_err());
}

#[test]
fn modifying_extracted_data_requires_new_admission() {
    let mut run = run::parse(run_request()).unwrap().into_inner();
    run.config.execution.max_turns = Some(0);
    assert!(run::parse(serde_json::to_value(run).unwrap()).is_err());
    let mut context = context::parse(context_request()).unwrap().into_inner();
    context.config.budget_bytes = 0;
    assert!(context::parse(serde_json::to_value(context).unwrap()).is_err());
}

#[test]
fn artifact_named_decode_admits_and_returns_normalized_input() {
    use mrc_discovery_protocol::interfaces::artifact;
    let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"retrieve",
        "input":{"artifact_id":"00000000-0000-4000-8000-000000000001","relative_path":{"base64":"/w=="},"offset":0,"max_bytes":4},
        "config":{"store_root":"/not-present"},"output_targets":[{"id":"a","socket_path":"/tmp/observe.sock","select":{"kinds":["diagnostic"],"components":[]}}]});
    let admitted = decode::<artifact::Invocation>(&value).unwrap().into_inner();
    assert_eq!(admitted["input"]["relative_path"], json!([255]));
    assert_eq!(admitted["output_targets"][0]["socket_path"], "/tmp/observe.sock");
    assert_eq!(admitted, artifact::parse(value.clone()).unwrap().into_inner());
    let index = artifact::parse(json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"index",
        "input":{"artifact_id":"00000000-0000-4000-8000-000000000001"},"config":{"store_root":"/not-present"}})).unwrap();
    assert_eq!(index.as_inner()["config"]["preview"], Value::Null);
    for (pointer, replacement) in [("/input/max_bytes", json!(0)), ("/input/artifact_id", json!("bad")),
        ("/input/relative_path", json!("../outside")), ("/operation", json!("unknown")), ("/version", json!(2))] {
        let mut bad = value.clone(); *bad.pointer_mut(pointer).unwrap() = replacement;
        assert!(decode::<artifact::Invocation>(&bad).is_err(), "{pointer}");
        assert!(serde_json::from_value::<artifact::Invocation>(bad).is_err(), "{pointer}");
    }
}

#[test]
fn exec_named_decode_admits_arguments_and_config_without_extra_validation() {
    use mrc_discovery_protocol::interfaces::tool_exec;
    let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"exec",
        "input":{"command":"true","cwd":"/not-present","timeout_seconds":1,"max_output_bytes":1},"config":{}});
    let admitted = decode::<tool_exec::Request>(&value).unwrap();
    assert!(admitted.as_inner().config.capture_directory.is_none());
    round_trip(admitted);
    for (pointer, replacement) in [("/input/timeout_seconds", json!(-1)), ("/input/max_output_bytes", json!(0)),
        ("/input/cwd", json!("relative")), ("/input/command", json!("")), ("/operation", json!("unknown")), ("/version", json!(2))] {
        let mut bad = value.clone(); *bad.pointer_mut(pointer).unwrap() = replacement;
        assert!(decode::<tool_exec::Request>(&bad).is_err(), "{pointer}");
        assert!(serde_json::from_value::<tool_exec::Request>(bad).is_err(), "{pointer}");
    }
    let mut bad = value; bad["config"]["capture_directory"] = json!("relative");
    assert!(decode::<tool_exec::Request>(&bad).is_err());
}

#[test]
fn run_and_context_require_the_activity_trace_during_named_admission() {
    for value in [run_request(), context_request()] {
        let is_run=value["operation"]=="run";
        let accepted=|v:&Value| if is_run { decode::<run::Invocation>(v).is_ok() } else { decode::<context::Invocation>(v).is_ok() };
        assert!(accepted(&value));
        let mut missing=value.clone();missing.as_object_mut().unwrap().remove("trace_id");assert!(!accepted(&missing));
        for trace in [Value::Null,json!("bad"),json!(42)] {
            let mut invalid=value.clone();invalid["trace_id"]=trace;assert!(!accepted(&invalid));
        }
        if is_run {
            assert_eq!(run::parse(value.clone()).unwrap().as_inner().trace_id.to_string(), value["trace_id"].as_str().unwrap());
        } else {
            assert_eq!(context::parse(value.clone()).unwrap().as_inner().trace_id.to_string(), value["trace_id"].as_str().unwrap());
        }
    }
}

#[test]
fn run_dependency_channels_are_replaced_by_one_target_list() {
 for field in ["turn_channels","tool_channels","artifact_channels"] {
  let mut request=run_request();request["config"][field]=json!({});assert!(decode::<run::Invocation>(&request).is_err());
 }
 let mut request=run_request();request["output_targets"]=json!([{"id":"all","socket_path":"/tmp/out.sock","select":{"kinds":["diagnostic","result"],"components":[]}}]);
 let admitted:run::Invocation=decode(&request).unwrap();assert_eq!(round_trip(admitted)["output_targets"],request["output_targets"]);
}

