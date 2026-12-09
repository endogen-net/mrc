use mrc_discovery_protocol::{codec, component::{Request, Product}, report::Report,
    TraceId};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{Value, json};
use mrc_discovery_protocol::validation::Validate;

const TRACE: &str = "550e8400-e29b-41d4-a716-446655440000";
const TIME: i64 = 1_791_540_000_123;
fn decode<T: DeserializeOwned + Validate>(value: &Value) -> Result<T, mrc_discovery_protocol::validation::Invalid> {
    codec::decode(&serde_json::to_vec(value).unwrap(), 65_536)
}
fn matches<T: DeserializeOwned + Serialize + Validate>(value: &Value) {
    let record: T = decode(value).unwrap();
    let bytes = codec::encode(&record, 65_536).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), *value);
}
fn request(operation: &str, input: Value, config: Value) -> Value {
    json!({"trace_id":TRACE,"protocol":"mrc-component","version":1,"operation":operation,"input":input,"config":config})
}
fn error() -> Value {
    json!({"trace_id":TRACE,"timestamp_ms":TIME,"protocol":"mrc-message","version":2,"record":"report","report_id":"00000000-0000-4000-8000-000000000001","instance_id":"00000000-0000-4000-8000-000000000002","component_version":"1","facts_version":1,"facts":{},"disposition":"terminal",
        "component":"mrc-turn","level":"error","code":"provider_request_rejected",
        "message":"Provider rejected the model request","outcome":"failed",
        "request_id":"turn-42","facts":{"provider":{"name":"provider","code":"unsupported_value",
            "message":"Original explanation","request_id":"provider-request"}}})
}
#[test]
fn uuid_shape_and_schema_share_the_same_spelling_without_generating_ids() {
    let schema = jsonschema::validator_for(&mrc_discovery_protocol::correlation::schema()).unwrap();
    for value in [TRACE, "00000000-0000-0000-0000-000000000000", "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF"] {
        assert!(schema.is_valid(&json!(value)));
        let id = TraceId::parse(value).unwrap();
        assert_eq!(id.to_string(), value.to_ascii_lowercase());
        assert_eq!(serde_json::to_value(id).unwrap(), json!(value.to_ascii_lowercase()));
    }
    for bad in [json!(null), json!(42), json!(""), json!("not-a-uuid"),
        json!("550e8400e29b41d4a716446655440000"), json!(format!("urn:uuid:{TRACE}")),
        json!(format!(" {TRACE}")), json!("550e8400-e29b-41d4-a716-44665544000z")] {
        assert!(!schema.is_valid(&bad), "{bad}");
        assert!(serde_json::from_value::<TraceId>(bad).is_err());
    }
}
#[test]
fn operational_envelopes_require_trace_and_do_not_add_timestamps() {
    let value = request("operation", json!({}), json!({}));
    matches::<Request<Value,Value>>(&value);
    let product = json!({"trace_id":TRACE,"protocol":"mrc-component","version":1,"result":{}});
    matches::<Product<Value>>(&product);
    for valid in [value, product] {
        let is_request = valid.get("operation").is_some();
        let schema = if is_request { mrc_discovery_protocol::schemas::request() } else { mrc_discovery_protocol::schemas::product() };
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&valid));
        for invalid in [None, Some(Value::Null), Some(json!("bad")), Some(json!(1))] {
            let mut bad = valid.clone();
            match invalid {Some(v)=>{bad["trace_id"]=v},None=>{bad.as_object_mut().unwrap().remove("trace_id");}}
            assert!(!validator.is_valid(&bad));
            if is_request { assert!(decode::<Request<Value,Value>>(&bad).is_err()); }
            else { assert!(decode::<Product<Value>>(&bad).is_err()); }
        }
    }
}
#[test]
fn named_admission_retains_trace_and_rejects_missing_or_invalid_trace() {
    let cases = [
        ("auth",request("credentials",json!({"account_id":"account"}),json!({}))),
        ("execute",request("describe",json!({}),json!({"paths":[]}))),
        ("artifact",request("allocate",json!({}),json!({"store_root":"/not-present"}))),
        ("state",request("interaction_record",json!({"input":null,"execution":null}),json!({"database_path":"/not-present.sqlite"}))),
        ("policy",request("document_get",json!({"document_id":"doc","revision":1}),json!({"database_path":"/not-present.sqlite"}))),
        ("understanding",request("current",json!({"scope_id":"scope","understanding_type":"consolidation"}),json!({"database_path":"/not-present.sqlite"}))),
        ("tool-exec",request("exec",json!({"command":"true","cwd":"/not-present","timeout_seconds":1,"max_output_bytes":1}),json!({}))),
        ("tool-understanding",request("describe_tools",json!({}),json!({}))),
    ];
    for (name, value) in cases {
        let accepted = |v: Value| -> bool {
            let trace = TraceId::parse(TRACE).unwrap();
            match name {
                "auth"=>decode::<mrc_wire_provider::auth::Request>(&v).is_ok_and(|r|r.0.trace_id==trace),
                "execute"=>mrc_wire_execute::execute::Request::from_value(v).is_ok_and(|r|r.trace_id==trace),
                "artifact"=>mrc_wire_artifact::artifact::parse(v).is_ok_and(|r|r.as_inner()["trace_id"]==TRACE),
                "state"=>mrc_wire_session::state::Request::parse(v).is_ok_and(|r|r.trace_id==trace),
                "policy"=>mrc_wire_knowledge::policy::Request::parse(v).is_ok_and(|r|r.trace_id==trace),
                "understanding"=>mrc_wire_knowledge::understanding::Request::parse(v).is_ok_and(|r|r.trace_id==trace),
                "tool-exec"=>decode::<mrc_wire_shell::tool_exec::Request>(&v).is_ok_and(|r|r.as_inner().trace_id==trace),
                "tool-understanding"=>mrc_wire_knowledge::tool_understanding::Request::parse(v).is_ok_and(|r|r.trace_id==trace),
                _=>unreachable!(),
            }
        };
        assert!(accepted(value.clone()), "{name}");
        let mut missing=value.clone();missing.as_object_mut().unwrap().remove("trace_id");
        assert!(!accepted(missing),"{name}");
        for invalid in [Value::Null,json!("bad"),json!(42)] {
            let mut bad=value.clone();bad["trace_id"]=invalid;assert!(!accepted(bad),"{name}");
        }
    }
}
#[test]
fn error_round_trip_preserves_context_source_correlation_and_emitter_time() {
    let value=error();matches::<Report>(&value);
    let validator=jsonschema::validator_for(&mrc_discovery_protocol::report::header_schema()).unwrap();
    assert!(validator.is_valid(&value));
    let mut early=value.clone();early["outcome"]=json!("rejected");
    early.as_object_mut().unwrap().remove("trace_id");
    matches::<Report>(&early);assert!(validator.is_valid(&early));
    // No trace can be known on a pre-admission input read failure either.
    early["code"]=json!("input_io_failed");early["outcome"]=json!("failed");
    assert!(decode::<Report>(&early).is_ok());
    let mut warning=value.clone();warning["level"]=json!("warning");warning["disposition"]=json!("observation");warning.as_object_mut().unwrap().remove("outcome");
    matches::<Report>(&warning);assert!(validator.is_valid(&warning));
    warning.as_object_mut().unwrap().remove("trace_id");
    assert!(decode::<Report>(&warning).is_ok());assert!(validator.is_valid(&warning));
    for bad in [Value::Null,json!("bad"),json!(42)] {
        let mut invalid=value.clone();invalid["trace_id"]=bad;
        assert!(decode::<Report>(&invalid).is_err());assert!(!validator.is_valid(&invalid));
    }
}
#[test]
fn timestamps_are_required_signed_integer_milliseconds_not_generated_defaults() {
    let value=error();
    let accepted=|v:&Value| decode::<Report>(v).is_ok();
    let validator=jsonschema::validator_for(&mrc_discovery_protocol::report::header_schema()).unwrap();
    assert!(accepted(&value));assert!(validator.is_valid(&value));
    for time in [i64::MIN,0,i64::MAX] {let mut valid=value.clone();valid["timestamp_ms"]=json!(time);assert!(accepted(&valid));assert!(validator.is_valid(&valid));}
    let mut missing=value.clone();missing.as_object_mut().unwrap().remove("timestamp_ms");assert!(!accepted(&missing));assert!(!validator.is_valid(&missing));
    for invalid in [Value::Null,json!("123"),json!(1.5),json!(u64::MAX)] {
        let mut bad=value.clone();bad["timestamp_ms"]=invalid;assert!(!accepted(&bad));assert!(!validator.is_valid(&bad));
    }
}

#[test]
fn strict_decoding_rejects_ambiguous_trace_and_time_fields() {
    let bytes=serde_json::to_string(&error()).unwrap();
    let duplicate=bytes.replace(&format!("\"trace_id\":\"{TRACE}\""), &format!("\"trace_id\":\"{TRACE}\",\"trace_id\":\"{TRACE}\""));
    assert!(codec::decode::<Report>(duplicate.as_bytes(),65536).is_err());
    let duplicate=bytes.replace(&format!("\"timestamp_ms\":{TIME}"),&format!("\"timestamp_ms\":{TIME},\"timestamp_ms\":0"));
    assert!(codec::decode::<Report>(duplicate.as_bytes(),65536).is_err());
}
