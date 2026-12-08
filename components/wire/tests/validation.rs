use mrc_discovery_protocol::{codec, component::*, message::*, report::Report, Discovery, validation::Validate};
use serde_json::{json, Value};
fn decode<T: serde::de::DeserializeOwned + Validate>(v: &Value) -> Result<T, mrc_discovery_protocol::validation::Invalid> {
    codec::decode(&serde_json::to_vec(v).unwrap(), 100_000)
}
fn request() -> Value { json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"test","input":{},"config":{}}) }
fn message() -> Value { json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","timestamp_ms":123,"protocol":"mrc-message","version":2,"record":"report","report_id":"00000000-0000-4000-8000-000000000001","instance_id":"00000000-0000-4000-8000-000000000002","component_version":"1","facts_version":1,"facts":{},"disposition":"terminal","component":"mrc-test","level":"error","code":"input_invalid","message":"Invalid input","outcome":"rejected"}) }
#[test]
fn common_request_and_product_invariants() {
    let mut v = request();
    let r: Request<Value, Value> = decode(&v).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&codec::encode(&r, 1000).unwrap()).unwrap(), v);
    for (k, x) in [("version",json!(2)),("operation",json!("")),("request_id",json!(null)),("request_id",json!("")),("input",json!([])),("config",json!(false)),("extra",json!(1))] {
        let mut bad = v.clone(); bad[k] = x;
        assert!(decode::<Request<Value, Value>>(&bad).is_err(), "{k}");
    }
    v["request_id"] = json!("é".repeat(128));
    assert!(decode::<Request<Value, Value>>(&v).is_ok());
    v["request_id"] = json!("é".repeat(129));
    assert!(decode::<Request<Value, Value>>(&v).is_err());
    for result in [json!([]), json!(null), json!("text")] {
        assert!(decode::<Product<Value>>(&json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":result})).is_err());
    }
}
#[test]
fn strict_json_and_explicit_byte_limits() {
    for raw in [r#"{"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"version":1,"operation":"test","input":{},"config":{}}"#,
        r#"{"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"test","input":{"a":[{"x":1,"\u0078":2}]},"config":{}}"#] {
        assert!(codec::decode::<Request<Value, Value>>(raw.as_bytes(), 1000).is_err());
    }
    let bytes = serde_json::to_vec(&request()).unwrap();
    assert!(codec::decode::<Request<Value,Value>>(&bytes, bytes.len()).is_ok());
    assert!(codec::decode::<Request<Value,Value>>(&bytes, bytes.len()-1).is_err());
    let r: Request<Value, Value> = decode(&request()).unwrap();
    assert!(codec::encode(&r, bytes.len()-1).is_err());
    let mut trailing = bytes.clone(); trailing.extend_from_slice(b" {}");
    assert!(codec::decode::<Request<Value,Value>>(&trailing, 1000).is_err());
    // Common diagnostics do not echo untrusted values.
    let error = codec::decode::<Request<Value,Value>>(b"SECRET_SENTINEL", 1000).unwrap_err();
    assert!(!error.to_string().contains("SECRET_SENTINEL"));
}
#[test]
fn error_syntax_bounds_and_settlement() {
    for code in ["", "Bad", "1bad", "bad-code"] {
        let mut v = message(); v["code"] = json!(code);
        assert!(decode::<Report>(&v).is_err());
    }
    for (k,x) in [("version",json!(1)),("component",json!("")),("facts",json!([])),("message",json!("x".repeat(MAX_MESSAGE_BYTES+1))),("code",json!("a".repeat(MAX_CODE_BYTES+1)))] {
        let mut v = message(); v[k] = x; assert!(decode::<Report>(&v).is_err());
    }
    for outcome in ["rejected", "cancelled", "limit", "failed", "delivery_failed"] {
        let mut v = message(); v["outcome"] = json!(outcome); v["settlement"] = json!("uncertain");
        assert_eq!(decode::<Report>(&v).is_ok(), matches!(outcome,"failed"|"delivery_failed"));
    }
    let mut v = message(); v["level"] = json!("warning"); v["disposition"] = json!("observation"); v.as_object_mut().unwrap().remove("outcome");
    let w: Report = decode(&v).unwrap(); assert!(codec::encode(&w, 1000).is_ok());
    v["settlement"] = json!("uncertain"); assert!(decode::<Report>(&v).is_err());
    let mut m: Report = decode(&message()).unwrap();
    m.version=1;
    assert!(codec::encode(&m, 1000).is_err());
}
#[test]
fn socket_channels_and_output_versions() {
 for path in ["", "relative", "/bad\0path"] {
  let mut v=request();v["output_targets"]=json!([{"id":"a","socket_path":path,"select":{"kinds":["error"],"components":[]}}]);assert!(decode::<Request<Value,Value>>(&v).is_err());
 }
 let value=json!({"protocol":"mrc-output","version":2,"timestamp_ms":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","target_id":"a","component":"mrc-test","instance_id":"instance","kind":"result","surface":"diagnostic","values":{"":{}}});
 assert!(decode::<mrc_discovery_protocol::output::Record>(&value).is_ok());
 let mut bad=value;bad["version"]=json!(1);assert!(decode::<mrc_discovery_protocol::output::Record>(&bad).is_err());
}


#[test]
fn discovery_and_execution_contract_checks() {
    let mut v = json!({"discovery_version":2,"component":{"id":"mrc-test","executable":"mrc-test","version":"1","description":"Test"},"contracts":[{"id":"mrc-component","version":1,"invocation":["invoke"],"transport":"stdio","max_input_bytes":1024,"max_output_bytes":1024,"response":{},"request":{},"configuration":{},"configuration_location":"config","execution":{"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},"messages":{"schema":{},"max_record_bytes":1024,"max_records":1,"max_total_bytes":1025},"budgets":{"required_delivery_ms":1,"cleanup_ms":1,"optional_connect_ms":1,"optional_write_ms":1,"optional_buffer_bytes":1,"lifecycle":{}}}}]});
    v["contracts"][0]["execution"]["messages"]=serde_json::to_value(mrc_discovery_protocol::execution::ReportStream::new()).unwrap();
    assert!(decode::<Discovery>(&v).is_ok());
    for pointer in ["/discovery_version", "/contracts/0/execution/requests_per_process", "/contracts/0/execution/exits/success", "/contracts/0/execution/budgets/cleanup_ms", "/contracts/0/execution/messages/max_frame_bytes"] {
        let mut bad = v.clone(); *bad.pointer_mut(pointer).unwrap() = json!(0);
        // success must be zero, so use a nonzero incorrect value for this one.
        if pointer.ends_with("success") { *bad.pointer_mut(pointer).unwrap() = json!(1); }
        assert!(decode::<Discovery>(&bad).is_err(), "{pointer}");
    }
    v["contracts"][0]["invocation"] = json!(["invoke", "--stream"]);
    assert!(decode::<Discovery>(&v).is_err());
}
