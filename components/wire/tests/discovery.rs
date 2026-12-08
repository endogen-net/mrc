use mrc_discovery_protocol::{Discovery, execution::ExecutionContract, schemas};
use serde_json::{Value, json};

fn execution() -> Value {
    json!({"requests_per_process":1,
        "exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
        "messages":mrc_discovery_protocol::execution::ReportStream::new(),
        "budgets":{"required_delivery_ms":100,"cleanup_ms":100,"optional_connect_ms":10,
            "optional_write_ms":10,"optional_buffer_bytes":4097,"lifecycle":{}}})
}
fn discovery() -> Value {
    json!({"discovery_version":2,"component":{"id":"test","executable":"mrc-test","version":"0.1.0","description":"Test contract"},
        "contracts":[{"id":"mrc-component","version":1,"invocation":["invoke"],"transport":"json-lines",
            "max_input_bytes":4096,"max_output_bytes":4096,"request":{},"response":{},
            "configuration":{},"configuration_location":"config","execution":execution()}]})
}
#[test]
fn discovery_roundtrips_owner_schemas_and_explicit_execution_bounds() {
    let value = discovery();
    let wire: Discovery = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(wire).unwrap(), value);
    let mut value = value;
    value["contracts"][0].as_object_mut().unwrap().remove("execution");
    let wire: Discovery = serde_json::from_value(value.clone()).unwrap();
    assert!(wire.contracts[0].execution.is_none());
    assert_eq!(serde_json::to_value(wire).unwrap(), value);
}
#[test]
fn discovery_rejects_null_metadata_instead_of_claiming_unaligned_omission() {
    for field in ["execution", "response", "max_output_bytes"] {
        let mut value = discovery(); value["contracts"][0][field] = Value::Null;
        assert!(serde_json::from_value::<Discovery>(value).is_err(), "{field}");
    }
    let mut value = execution(); value["observations"] = Value::Null;
    assert!(serde_json::from_value::<ExecutionContract>(value).is_err());
    for field in ["requests_per_process", "exits", "messages", "budgets"] {
        let mut value = execution(); value.as_object_mut().unwrap().remove(field);
        assert!(serde_json::from_value::<ExecutionContract>(value).is_err(), "{field}");
    }
    let mut value = execution(); value["stream"] = json!(true);
    assert!(serde_json::from_value::<ExecutionContract>(value).is_err());
}
#[test]
fn schema_forbids_stream_even_without_execution_and_pins_generic_exits() {
    let schema: Value = serde_json::from_str(schemas::DISCOVERY).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&discovery()));
    let mut stream = discovery();
    stream["contracts"][0].as_object_mut().unwrap().remove("execution");
    stream["contracts"][0]["invocation"] = json!(["invoke", "--stream"]);
    assert!(!validator.is_valid(&stream));
    for field in ["response", "max_output_bytes"] {
        let mut invalid = discovery(); invalid["contracts"][0].as_object_mut().unwrap().remove(field);
        assert!(!validator.is_valid(&invalid), "{field}");
    }
    let schema: Value = serde_json::from_str(schemas::EXECUTION).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&execution()));
    let mut invalid = execution(); invalid["requests_per_process"] = json!(2);
    assert!(!validator.is_valid(&invalid));
    for name in ["success", "production_failure", "input_rejection", "delivery_failure"] {
        let mut invalid = execution(); invalid["exits"][name] = json!(99);
        assert!(!validator.is_valid(&invalid), "{name}");
    }
    for field in ["messages", "observations"] {
        let mut invalid = execution(); invalid[field] = json!({"schema":{},"max_records":1,"max_total_bytes":100});
        assert!(!validator.is_valid(&invalid), "{field}");
    }
}
#[test]
fn schema_constrains_uncertainty_without_erasing_partial_products() {
    let schema: Value = serde_json::from_str(schemas::MESSAGE).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let message = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","timestamp_ms":123,"protocol":"mrc-message","version":2,"record":"report","report_id":"00000000-0000-4000-8000-000000000001","instance_id":"00000000-0000-4000-8000-000000000002","component_version":"1","facts_version":1,"facts":{},"disposition":"terminal","component":"mrc-turn",
        "level":"error","code":"cancelled","message":"Stopped","outcome":"failed","settlement":"uncertain"});
    assert!(validator.is_valid(&message));
    for outcome in ["failed", "delivery_failed", "cancelled", "rejected", "limit"] {
        let mut value = message.clone(); value["outcome"] = json!(outcome);
        assert_eq!(validator.is_valid(&value), matches!(outcome,"failed"|"delivery_failed"));
    }
    let mut warning = message.clone(); warning["level"] = json!("warning");
    assert!(!validator.is_valid(&warning));
    warning.as_object_mut().unwrap().remove("settlement");
    warning.as_object_mut().unwrap().remove("outcome");warning["disposition"]=json!("observation");
    assert!(validator.is_valid(&warning));
    let schema: Value = serde_json::from_str(schemas::PRODUCT).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let partial = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{"result_complete":false}});
    assert!(validator.is_valid(&partial));
    for field in ["status", "error", "warnings", "settlement"] {
        let mut value = partial.clone(); value[field] = json!("failed");
        assert!(!validator.is_valid(&value));
    }
}

#[test]
fn zero_optional_budgets_describe_nonblocking_attempts_not_failed_work() {
    let mut value = execution();
    value["budgets"]["optional_connect_ms"] = json!(0);
    value["budgets"]["optional_write_ms"] = json!(0);
    let bytes = serde_json::to_vec(&value).unwrap();
    assert!(mrc_discovery_protocol::codec::decode::<ExecutionContract>(&bytes, bytes.len()).is_ok());
    let schema = mrc_discovery_protocol::schemas::execution();
    assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&value));
    for field in ["required_delivery_ms","cleanup_ms","optional_buffer_bytes"] {
        let mut invalid = value.clone(); invalid["budgets"][field] = json!(0);
        let bytes = serde_json::to_vec(&invalid).unwrap();
        assert!(mrc_discovery_protocol::codec::decode::<ExecutionContract>(&bytes, bytes.len()).is_err());
        assert!(!jsonschema::validator_for(&schema).unwrap().is_valid(&invalid));
    }
}

#[test]
fn unavailable_cleanup_deadline_is_omitted_not_zero_or_null() {
    let mut value = execution();
    value["budgets"].as_object_mut().unwrap().remove("cleanup_ms");
    let contract: mrc_discovery_protocol::execution::ExecutionContract =
        mrc_discovery_protocol::codec::decode(&serde_json::to_vec(&value).unwrap(), 65536).unwrap();
    assert!(contract.budgets.cleanup_ms.is_none());
    let schema = mrc_discovery_protocol::schemas::execution();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&value));
    for invalid in [serde_json::json!(0), serde_json::Value::Null] {
        let mut bad = value.clone(); bad["budgets"]["cleanup_ms"] = invalid;
        assert!(mrc_discovery_protocol::codec::decode::<mrc_discovery_protocol::execution::ExecutionContract>(
            &serde_json::to_vec(&bad).unwrap(),65536).is_err());
        assert!(!validator.is_valid(&bad));
    }
}

#[test]
fn roles_are_typed_and_independent_of_component_names() {
    use mrc_discovery_protocol::ComponentRole;
    let mut value = discovery();
    value["component"]["role"] = json!("turn");
    let decoded: Discovery = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(decoded.component.role, Some(ComponentRole::Turn));
    assert_eq!(decoded.component.executable, "mrc-test");
    let schema = schemas::discovery();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&value));
    for invalid in [json!(null), json!("npc_action_processor")] {
        value["component"]["role"] = invalid;
        assert!(serde_json::from_value::<Discovery>(value.clone()).is_err());
        assert!(!validator.is_valid(&value));
    }
}
