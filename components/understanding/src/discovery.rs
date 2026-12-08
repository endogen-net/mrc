//! Static schemas derive from the authoritative operation/input/result definitions.
use crate::contract::{self, *};
use mrc_discovery_protocol::{Component, Contract, Discovery};
use serde_json::{Value, json};

// Embedded schemas use definitions at the document root, not broken nested refs.
fn hoist(mut schema: Value, definitions: &mut serde_json::Map<String, Value>) -> Value {
    if let Some(defs) = schema.as_object_mut().expect("schema object").remove("$defs") {
        for (name, definition) in defs.as_object().expect("schema definitions") {
            if let Some(existing) = definitions.insert(name.clone(), definition.clone()) {
                assert_eq!(existing, *definition, "inconsistent owned schema definition");
            }
        }
    }
    schema.as_object_mut().expect("schema object").remove("$schema");
    schema
}
pub fn describe() -> Discovery {
    let configuration = mrc_discovery_protocol::schemas::generated::<Config>();

    let mut response_defs = serde_json::Map::new();
    let mut operations = mrc_discovery_protocol::schemas::generated::<Operation>();
    let mut results = Vec::new();
    let mut operation_results = serde_json::Map::new();
    for variant in operations["oneOf"].as_array_mut().expect("operation variants").drain(..) {
        let name = variant["properties"]["op"]["const"].as_str().expect("operation name").to_owned();
        let result = hoist(contract::result_schema(&name), &mut response_defs);
        results.push(result.clone());
        operation_results.insert(name.clone(), result);

    }
    let mut response = mrc_discovery_protocol::schemas::product();
    response["properties"]["result"] = json!({"anyOf":results});
    response["$defs"] = response_defs.into();
    response["x-mrc-operation-results"] = operation_results.into();
    Discovery {
        live_interfaces: vec![],
        discovery_version: 2,
        component: Component { role: Some(mrc_discovery_protocol::ComponentRole::Understanding), id: COMPONENT.into(), executable: COMPONENT.into(), version: env!("CARGO_PKG_VERSION").into(), description: DESCRIPTION.into() },
        contracts: vec![Contract {
            owner: Some("understanding".into()),
            id: COMPONENT.into(), version: 1, invocation: vec!["invoke".into()], transport: "json-lines".into(),
            max_input_bytes: MAX_REQUEST as u64, max_output_bytes: Some(MAX_RESPONSE as u64), response: Some(response),
            request: mrc_discovery_protocol::interfaces::understanding::request_schema(),
            configuration, execution: Some(crate::contract::execution()), configuration_location: "config".into(),
        }],
    }
}
