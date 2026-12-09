//! Understanding tool public shapes. No executable or storage implementation.
use serde::{Deserialize, Serialize};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde_json::{Value, json};

pub const COMPONENT: &str = "mrc-tool-understanding";
pub const MAX_REQUEST: usize = 1_048_576;
pub const MAX_RESPONSE: usize = 16_777_216;
pub const MAX_CONTENT: usize = 524_288;
pub const CLEANUP_SECONDS: u64 = 2;
pub const DELIVERY_SECONDS: u64 = 5;

macro_rules! text {
    ($name:ident, $max:expr, $nul:expr, $path:expr) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(pub String);
        impl TryFrom<String> for $name {
            type Error = &'static str;
            fn try_from(s: String) -> Result<Self, Self::Error> {
                if s.is_empty() || s.len() > $max || (!$nul && s.contains('\0')) || ($path && !s.starts_with('/')) {
                    return Err("invalid text");
                }
                Ok(Self(s))
            }
        }
        impl JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> { stringify!($name).into() }
            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                let mut v = json!({"type":"string","minLength":1,"x-mrc-max-utf8-bytes":$max});
                if $path { v["pattern"] = json!("^/[^\\u0000]*$"); }
                else if !$nul { v["pattern"] = json!("^[^\\u0000]+$"); }
                v.try_into().expect("text schema")
            }
        }
    };
}
text!(AbsolutePath, MAX_REQUEST, false, true);
text!(Correlation, 256, true, false);

macro_rules! integer {
    ($name:ident, $min:expr, $max:expr) => {
        #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
        #[serde(try_from = "i64")]
        pub struct $name(pub i64);
        impl TryFrom<i64> for $name {
            type Error = &'static str;
            fn try_from(n: i64) -> Result<Self, Self::Error> {
                if !($min..=$max).contains(&n) { return Err("invalid integer"); }
                Ok(Self(n))
            }
        }
        impl JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> { stringify!($name).into() }
            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json!({"type":"integer","minimum":$min,"maximum":$max}).try_into().expect("integer schema")
            }
        }
    };
}
integer!(Timeout, 1, i64::MAX);

pub use super::understanding::{Id,Content,Coverage,Revision as Ordinal,Revision as ExpectedRevision};
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishInput { pub content: Content }
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CurrentConfig {
    pub runtime_gate: super::runtime_gate::Binding, pub database_path: AbsolutePath, pub scope_id: Id,
    #[serde(default)]
    pub timeout_seconds: Option<Timeout>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishConfig {
    pub runtime_gate: super::runtime_gate::Binding, pub database_path: AbsolutePath, pub scope_id: Id,
    pub coverage: Coverage, pub expected_revision: ExpectedRevision,
    #[serde(default)]
    pub timeout_seconds: Option<Timeout>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    #[schemars(schema_with = "socket_path_schema")]
    pub socket_path: AbsolutePath,
}
fn socket_path_schema(_: &mut SchemaGenerator) -> Schema {
    json!({"type":"string","minLength":1,"pattern":"^/[^\\u0000]*$","x-mrc-max-utf8-bytes":107}).try_into().expect("socket schema")
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    trace_id: crate::TraceId,
    protocol: String, version: u32, operation: String, input: Value, config: Value,
    request_id: Option<Correlation>, #[serde(default)] output_targets: Vec<crate::output::Target>, #[serde(default)] result_delivery: crate::output::ResultDelivery,
}
pub struct Request { pub trace_id: crate::TraceId, pub operation: Operation, pub request_id: Option<Correlation>, pub output_targets: Vec<crate::output::Target>, pub result_delivery: crate::output::ResultDelivery }
pub enum Operation {
    Describe,
    Publish(PublishInput, PublishConfig),
    Current(CurrentConfig),
}
impl Operation {
    pub fn schema_definitions() -> Vec<(&'static str, Value, Value, &'static str)> {
        vec![
            ("describe_tools", crate::schemas::generated::<Empty>(), crate::schemas::generated::<Empty>(), "Describe consolidation tools without dependencies or storage effects."),
            ("understanding_publish", crate::schemas::generated::<PublishInput>(), crate::schemas::generated::<PublishConfig>(), "Publish supplied consolidation content with caller-bound scope, source coverage and revision guard. Does not verify semantic accuracy."),
            ("understanding_current", crate::schemas::generated::<Empty>(), crate::schemas::generated::<CurrentConfig>(), "Read the caller-bound scope's current consolidation, or null when absent."),
        ]
    }
}
impl Request {
    pub fn parse(v: Value) -> Result<Self, crate::validation::Invalid> {
        crate::correlation::required_trace(&v)?;
        for k in ["request_id", "output_targets", "result_delivery"] { if v.get(k).is_some_and(Value::is_null) { return Err(crate::validation::Invalid("invalid understanding tool shape")); } }
        let e: Envelope = serde_json::from_value(v).map_err(|_| crate::validation::Invalid("invalid understanding tool shape"))?;
        if e.protocol != "mrc-component" || e.version != 1 { return Err(crate::validation::Invalid("invalid understanding tool shape")); }
        crate::output::validate_targets(&e.output_targets)?;
        let input = |v| serde_json::from_value::<Empty>(v).map_err(|_| crate::validation::Invalid("invalid understanding tool shape"));
        let operation = match e.operation.as_str() {
            "describe_tools" => { input(e.input)?; input(e.config)?; Operation::Describe }
            "understanding_current" => { input(e.input)?; Operation::Current(serde_json::from_value(e.config).map_err(|_| crate::validation::Invalid("invalid understanding tool shape"))?) }
            "understanding_publish" => Operation::Publish(serde_json::from_value(e.input).map_err(|_| crate::validation::Invalid("invalid understanding tool shape"))?, serde_json::from_value(e.config).map_err(|_| crate::validation::Invalid("invalid understanding tool shape"))?),
            _ => return Err(crate::validation::Invalid("invalid understanding tool shape")),
        };
        match &operation {
            Operation::Publish(_,c)=>crate::validation::Validate::validate(&c.runtime_gate)?,
            Operation::Current(c)=>crate::validation::Validate::validate(&c.runtime_gate)?,
            Operation::Describe=>{},
        }
        Ok(Self { trace_id: e.trace_id, operation, request_id: e.request_id, output_targets:e.output_targets, result_delivery:e.result_delivery })
    }
}
pub use super::understanding::{UnderstandingType,Record,CurrentResult,Effects,Publication,TransactionSettlement as Transaction};
pub use super::understanding::RecordResult as PublishResult;

pub fn response_schema() -> Value {
    let mut defs = serde_json::Map::new();
    let published = hoist(crate::schemas::generated::<PublishResult>(), &mut defs);
    let current = hoist(crate::schemas::generated::<CurrentResult>(), &mut defs);
    let effects = hoist(crate::schemas::generated::<Effects>(), &mut defs);
    let rejection = hoist(crate::schemas::generated::<crate::tools::RejectedResult>(), &mut defs);
    let descriptions = json!({"type":"object","additionalProperties":false,"properties":{"tools":{"type":"array","minItems":1,"maxItems":1,"items":{
        "type":"object","additionalProperties":false,"properties":{"version":{"const":1},"name":{"type":"string"},"description":{"type":"string"},"parameters":{"type":"object"},"runtime_target":{"const":"understanding"}},"required":["version","name","description","parameters","runtime_target"]}}},"required":["tools"]});
    let results = json!({"anyOf":[published,current,descriptions]});
    let partial=json!({"type":"object","properties":{"result_complete":{"const":false},
        "understanding":current["properties"]["understanding"].clone(),
        "transaction":effects["properties"]["transaction"].clone(),
        "publication":effects["properties"]["publication"].clone()},"required":["result_complete"],"additionalProperties":false});
    { let mut schema = crate::schemas::product();
        schema["properties"]["result"] = json!({"anyOf":[results,partial,rejection]});
        schema["$defs"] = json!(defs);
        schema["x-mrc-operation-results"] = json!({"understanding_publish":published,"understanding_current":current,"describe_tools":descriptions});
        schema
    }
}

pub fn hoist(mut v: Value, defs: &mut serde_json::Map<String, Value>) -> Value {
    if let Some(d) = v.as_object_mut().expect("schema object").remove("$defs") {
        for (k, value) in d.as_object().expect("schema definitions") {
            if let Some(old) = defs.insert(k.clone(), value.clone()) { assert_eq!(old, *value, "inconsistent schema definition"); }
        }
    }
    v.as_object_mut().unwrap().remove("$schema");
    v
}

/// Operation envelopes project shared framing and the same input/config types used by parsing.
pub fn request_schema() -> Value {
    let variants: Vec<_> = Operation::schema_definitions().into_iter().map(|(name,input,config,description)| {
        let mut schema = crate::schemas::request();
        schema["description"] = json!(description);
        schema["properties"]["operation"] = json!({"const":name});
        schema["properties"]["input"] = input;
        schema["properties"]["config"] = config;
        schema
    }).collect();
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema","oneOf":variants})
}
