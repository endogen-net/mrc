use mrc_discovery_protocol::interfaces::run;
use serde_json::{Value, json};

const TRACE: &str = "12345678-1234-4234-8234-123456789abc";

fn request() -> Value {
    let mut request = json!({
        "protocol":"mrc-component", "version":1, "trace_id":TRACE, "operation":"run",
        "input":{"history":[],"items":[]},
        "config":{
            "credentials":{"type":"snapshot","access_token":"synthetic","expires_at":0},
            "settings":{"model":"test","instructions":"","reasoning_effort":"low","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"/nonexistent/turn"},
            "execute_endpoint":{"command":"/nonexistent/execute"}
        }
    });
    // Serialize the same RecordingConfig type used by Submit, rather than a
    // hand-picked subset that could silently omit newly added fields.
    let recording = run::RecordingConfig {
        submission: Default::default(),
        actor: Default::default(),
        state_endpoint: serde_json::from_value(json!({"command":"/nonexistent/state","args":[]})).unwrap(),
        database_path: "/nonexistent/state.sqlite".into(),
        scope: run::Scope::Scoped {scope_id:TRACE.into(), expected_history_head:1052},
        busy_timeout_ms:10_000,
        timeout_seconds:30,
    };
    request["config"]["recording"] = serde_json::to_value(recording).unwrap();
    request
}

#[test]
fn submit_serialized_recording_passes_run_admission_and_schema() {
    let validator = jsonschema::validator_for(&run::request_schema()).unwrap();
    for origin in [
        json!({"path":"direct","previous_trace_id":null,"previous_interaction_id":null}),
        json!({"path":"queue","previous_trace_id":TRACE,"previous_interaction_id":"prior-interaction"}),
        json!({"path":{"flow":{"flow_id":TRACE,"item_id":TRACE,"phase":"preparation"}}}),
        json!({"path":{"flow":{"flow_id":TRACE,"item_id":TRACE,"phase":"implementation"}}}),
        json!({}),
    ] {
        let mut value = request();
        value["config"]["recording"]["submission"] = origin;
        assert!(validator.is_valid(&value));
        let mut normalized = value.clone();
        run::normalize(&mut normalized).unwrap();
        run::parse(value).unwrap();
    }
    let mut value = request();
    value["config"]["recording"].as_object_mut().unwrap().remove("submission");
    assert!(validator.is_valid(&value));
    let parsed = run::parse(value).unwrap();
    assert!(matches!(parsed.as_inner().config.recording.as_ref().unwrap().submission.path, run::SubmissionPath::Direct));
}

#[test]
fn malformed_submission_provenance_is_rejected_by_schema_and_admission() {
    let validator = jsonschema::validator_for(&run::request_schema()).unwrap();
    for origin in [
        Value::Null,
        json!({"path":"unknown"}),
        json!({"path":"flow"}),
        json!({"path":{"flow":{"flow_id":TRACE,"phase":"preparation"}}}),
        json!({"path":{"flow":{"flow_id":TRACE,"item_id":TRACE,"phase":"verification"}}}),
        json!({"path":{"flow":{"flow_id":"bad-id","item_id":TRACE,"phase":"preparation"}}}),
        json!({"path":{"flow":{"flow_id":TRACE,"item_id":TRACE,"phase":"preparation","extra":true}}}),
        json!({"previous_trace_id":"not-a-uuid"}),
        json!({"previous_interaction_id":42}),
        json!({"unexpected":true}),
    ] {
        let mut value = request();
        value["config"]["recording"]["submission"] = origin;
        assert!(!validator.is_valid(&value));
        assert!(run::normalize(&mut value.clone()).is_err());
        assert!(run::parse(value).is_err());
    }
}
