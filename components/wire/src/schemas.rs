//! JSON Schema projections, not a second hand-maintained contract.
//! Regenerate checked-in discovery assets with `cargo run --example schemas`.
use schemars::{JsonSchema, Schema};
use serde_json::{Value, json};

/// The ordinary Schemars projection of a wire type. Constraints not expressible
/// in JSON Schema (UTF-8 bytes, duplicate keys) remain checked by the codec.
pub fn generated<T: JsonSchema>() -> Value {
    serde_json::to_value(schemars::generate::SchemaSettings::draft2020_12()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator().into_root_schema_for::<T>()).expect("wire schema serialization")
}

/// Serde's present optional fields accept omission, but not explicit null.
/// Applied only to those fields, never to genuinely nullable content.
pub(crate) fn non_nullable(schema: &mut Schema) {
    if let Some(Value::Array(types)) = schema.get_mut("type") {
        types.retain(|t| t != "null");
    }
    if let Some(Value::Array(options)) = schema.get_mut("anyOf") {
        options.retain(|s| s.get("type") != Some(&json!("null")));
    }
}

pub fn request() -> Value { generated::<crate::component::Request<Value, Value>>() }
pub fn product() -> Value { generated::<crate::component::Product<Value>>() }
pub fn output()->Value {generated::<crate::output::Record>()}
pub fn observation()->Value {let mut schema=generated::<crate::output::Record>();schema["properties"]["kind"]=json!({"const":"diagnostic"});schema}
pub fn discovery() -> Value { generated::<crate::Discovery>() }
pub fn execution() -> Value { generated::<crate::execution::ExecutionContract>() }

// Generated assets for callers that embed schema text. A regression compares
// every asset against its Rust projection, so edits cannot silently diverge.
pub const REQUEST: &str = include_str!("../schemas/request.json");
pub const PRODUCT: &str = include_str!("../schemas/product.json");
pub const MESSAGE: &str = include_str!("../schemas/message.json");
pub const OUTPUT: &str = include_str!("../schemas/output.json");
pub const OBSERVATION: &str = include_str!("../schemas/observation.json");
pub const DISCOVERY: &str = include_str!("../schemas/discovery.json");
pub const EXECUTION: &str = include_str!("../schemas/execution.json");

/// Project an existing tagged operation/input enum into the public envelope.
/// The operation discriminator is outside `input` on the executable protocol.
/// This only rearranges derived schemas; it adds no operation registry or rules.
pub fn operation_requests<O: JsonSchema, C: JsonSchema>() -> Value {
    let operations = generated::<O>();
    let mut variants = Vec::new();
    for mut input in operations["oneOf"].as_array().expect("tagged operations").clone() {
        let operation = input["properties"].as_object_mut().expect("operation fields").remove("op").expect("operation tag");
        input["required"].as_array_mut().expect("required fields").retain(|v| v != "op");
        let mut request = generated::<crate::component::Request<Value, C>>();
        request["properties"]["operation"] = operation;
        request["properties"]["input"] = input;
        variants.push(request);
    }
    let mut schema = json!({"$schema":"https://json-schema.org/draft/2020-12/schema","oneOf":variants});
    if let Some(definitions) = operations.get("$defs") { schema["$defs"] = definitions.clone(); }
    schema
}

/// Narrow the common observation envelope with component-owned identity/payload.
/// Transport behavior and payload semantics remain in the emitter.
pub fn component_observations(component:&str,payload:Value)->Value {
 let mut schema=observation();schema["properties"]["component"]=json!({"const":component});schema["x-mrc-source-payload"]=payload;schema
}
