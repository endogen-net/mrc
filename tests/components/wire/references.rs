use mrc_discovery_protocol::{component, schemas, interfaces::runtime_gate as gate};
use serde_json::Value;

#[test]
fn exported_schemas_are_self_contained() {
    for (name, value) in [
        ("error-store-request", schemas::generated::<mrc_discovery_protocol::error_store::Request>()),
        ("error-store-reply", schemas::generated::<mrc_discovery_protocol::error_store::Reply>()),
        ("observed-reports", schemas::generated::<mrc_discovery_protocol::observation::ObservedReports>()),
        ("runtime-gate-request", schemas::generated::<gate::Request>()),
        ("runtime-gate-reply", schemas::generated::<gate::Reply>()),
        ("runtime-gate-config", schemas::generated::<gate::Config>()),
        ("runtime-invoke-request", schemas::generated::<gate::AdapterRequest>()),
        ("request", schemas::request()),
        ("product", schemas::product()),
        ("message", mrc_discovery_protocol::report::schema()),
        ("output", schemas::output()),
        ("observation", schemas::observation()),
        ("discovery", schemas::discovery()),
        ("execution", schemas::execution()),
    ] {
        assert_eq!(value["$schema"], "https://json-schema.org/draft/2020-12/schema", "{name}");
        check_references(&value, &value);
    }
}

fn check_references(value: &Value, root: &Value) {
    match value {
        Value::Object(fields) => {
            if let Some(reference) = fields.get("$ref").and_then(Value::as_str) {
                let pointer = reference.strip_prefix('#').expect("schema must not depend on external files");
                assert!(root.pointer(pointer).is_some(), "unresolved reference {reference}");
            }
            for field in fields.values() { check_references(field, root); }
        }
        Value::Array(items) => for item in items { check_references(item, root); },
        _ => (),
    }
}

#[test]
fn execution_schema_and_rust_exit_constants_encode_the_same_agreement() {
    let execution = schemas::execution();
    for (name, code) in [
        ("success", component::EXIT_SUCCESS),
        ("production_failure", component::EXIT_PRODUCTION_FAILURE),
        ("input_rejection", component::EXIT_INPUT_REJECTION),
        ("delivery_failure", component::EXIT_DELIVERY_FAILURE),
    ] {
        let rule = &execution["properties"]["exits"]["properties"][name];
        assert_eq!(rule["const"], code);
    }
}
