use mrc_discovery_protocol::{component, schemas};
use serde_json::Value;
use std::path::Path;

#[test]
fn exported_schemas_embed_the_package_files() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas");
    for (file, embedded) in [
        ("request.json", schemas::REQUEST),
        ("product.json", schemas::PRODUCT),
        ("message.json", schemas::MESSAGE),
        ("observation.json", schemas::OBSERVATION),
        ("discovery.json", schemas::DISCOVERY),
        ("execution.json", schemas::EXECUTION),
    ] {
        assert_eq!(std::fs::read_to_string(directory.join(file)).unwrap(), embedded, "{file}");
        let value: Value = serde_json::from_str(embedded).unwrap();
        assert_eq!(value["$schema"], "https://json-schema.org/draft/2020-12/schema");
        check_references(&value, &value, &directory);
    }
}

fn check_references(value: &Value, root: &Value, directory: &Path) {
    match value {
        Value::Object(fields) => {
            if let Some(reference) = fields.get("$ref").and_then(Value::as_str) {
                if let Some(pointer) = reference.strip_prefix('#') {
                    assert!(root.pointer(pointer).is_some(), "unresolved reference {reference}");
                } else {
                    assert!(directory.join(reference).is_file(), "unresolved reference {reference}");
                }
            }
            for field in fields.values() { check_references(field, root, directory); }
        }
        Value::Array(items) => for item in items { check_references(item, root, directory); },
        _ => (),
    }
}

#[test]
fn execution_schema_and_rust_exit_constants_encode_the_same_agreement() {
    let execution: Value = serde_json::from_str(schemas::EXECUTION).unwrap();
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
