use mrc_discovery_protocol::{codec, validation::Validate};
use mrc_wire_provider::turn::{self, StreamData, StreamFrame};
use serde_json::{Value, json};
const TRACE: &str = "12345678-1234-4234-8234-123456789abc";
fn frame(result: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"turn-1","result":result})
}
#[test]
fn frames_validate_against_one_advertised_schema_and_completion_stays_distinct() {
    let schema = jsonschema::validator_for(&turn::stream_schema()).unwrap();
    let updates = [
        frame(json!({"type":"text_delta","sequence":1,"timestamp_ms":12,"delta":{"channel":"answer","output_index":1,"part_index":0,"text":"Hello"}})),
        frame(json!({"type":"text_delta","sequence":2,"timestamp_ms":13,"delta":{"channel":"reasoning_summary","output_index":0,"part_index":0,"text":"Public summary"}})),
        frame(json!({"result_complete":true,"turn":{"text":"Hello","calls":[],"continuation":{"opaque":"provider"}}})),
        frame(json!({"result_complete":false})),
    ];
    for (index, value) in updates.into_iter().enumerate() {
        assert!(schema.is_valid(&value));
        let decoded: StreamFrame = codec::decode(&serde_json::to_vec(&value).unwrap(), 65536).unwrap();
        decoded.validate().unwrap();
        assert_eq!(matches!(decoded.0.result, StreamData::Delta(_)), index < 2);
        if index < 2 { assert!(serde_json::from_value::<turn::Product>(value).is_err()); }
    }
}
#[test]
fn invalid_or_private_deltas_are_not_products() {
    let valid = frame(json!({"type":"text_delta","sequence":1,"timestamp_ms":12,"delta":{"channel":"answer","output_index":0,"part_index":0,"text":"Hello"}}));
    let schema = jsonschema::validator_for(&turn::stream_schema()).unwrap();
    for (path, replacement) in [("/version", json!(2)), ("/trace_id", json!("bad")), ("/result/sequence", json!(0)), ("/result/delta/channel", json!("reasoning_text")), ("/result/delta/text", json!("")), ("/result/delta/output_index", json!(10000))] {
        let mut bad = valid.clone(); *bad.pointer_mut(path).unwrap() = replacement;
        assert!(codec::decode::<StreamFrame>(&serde_json::to_vec(&bad).unwrap(), 65536).is_err());
    }
    let mut bad = valid; bad["result"]["calls"] = json!([]);
    assert!(!schema.is_valid(&bad));
    assert!(serde_json::from_value::<StreamFrame>(bad).is_err());
}
#[test]
fn output_selection_defaults_to_compatible_single_product_and_rejects_null() {
    let base = json!({"credentials":{"access_token":"synthetic","expires_at":9999999999u64},"settings":{"model":"synthetic","instructions":"","reasoning_effort":"none","reasoning_summary":"detailed","reasoning_context":"current_turn"}});
    let config: turn::Config = serde_json::from_value(base.clone()).unwrap();
    assert_eq!(config.output_mode, turn::OutputMode::Single);
    let mut stream = base; stream["output_mode"] = json!("stream");
    assert_eq!(serde_json::from_value::<turn::Config>(stream.clone()).unwrap().output_mode, turn::OutputMode::Stream);
    stream["output_mode"] = Value::Null;
    assert!(serde_json::from_value::<turn::Config>(stream).is_err());
}
