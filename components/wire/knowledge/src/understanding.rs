//! Understanding public interface; publication effects remain owner-owned.
use crate::validation::Invalid;
type Result<T> = std::result::Result<T, Invalid>;
use serde::{Deserialize, Serialize};
use serde_json::{Value,json};
use schemars::{JsonSchema,Schema,SchemaGenerator};
use std::path::PathBuf;
pub const COMPONENT: &str = "mrc-understanding";
pub const PROTOCOL: &str = "mrc-component";
pub const DESCRIPTION: &str = "Scoped supplied consolidation revisions with guarded atomic current publication.";
pub const MAX_REQUEST: usize = 1024 * 1024;
pub const MAX_RESPONSE: usize = 16 * 1024 * 1024;
pub const MAX_CONTENT: usize = 512 * 1024;
pub const MAX_ID: usize = 256;
pub const MAX_PAGE: usize = 1000;

// Byte bounds are deliberately not JSON Schema character bounds.
macro_rules! bounded_text {
    ($name:ident, $max:expr, $allow_nul:expr) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(pub String);
        impl TryFrom<String> for $name {
            type Error = &'static str;
            fn try_from(value: String) -> std::result::Result<Self, Self::Error> {
                if value.is_empty() || value.len() > $max || !$allow_nul && value.contains('\0') {
                    return Err("invalid bounded text");
                }
                Ok(Self(value))
            }
        }
        impl JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> { stringify!($name).into() }
            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                let mut schema = json!({"type":"string", "minLength":1, "x-mrc-max-utf8-bytes":$max});
                if !$allow_nul { schema["pattern"] = json!("^[^\\u0000]+$"); }
                schema.try_into().expect("text schema")
            }
        }
    };
}
bounded_text!(Id, MAX_ID, false);
bounded_text!(Content, MAX_CONTENT, true);

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "i64")]
pub struct Revision(pub i64);
impl TryFrom<i64> for Revision {
    type Error = &'static str;
    fn try_from(value: i64) -> std::result::Result<Self, Self::Error> {
        if value < 0 { return Err("negative revision or ordinal"); }
        Ok(Self(value))
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "usize")]
pub struct PageSize(pub usize);
impl TryFrom<usize> for PageSize {
    type Error = &'static str;
    fn try_from(value: usize) -> std::result::Result<Self, Self::Error> {
        if !(1..=MAX_PAGE).contains(&value) { return Err("invalid page size"); }
        Ok(Self(value))
    }
}

impl JsonSchema for Revision {
    fn schema_name() -> std::borrow::Cow<'static, str> { "Revision".into() }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json!({"type":"integer","minimum":0,"maximum":i64::MAX}).try_into().expect("revision schema")
    }
}
impl JsonSchema for PageSize {
    fn schema_name() -> std::borrow::Cow<'static, str> { "PageSize".into() }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json!({"type":"integer","minimum":1,"maximum":MAX_PAGE}).try_into().expect("page schema")
    }
}
fn absolute_path_schema(_: &mut SchemaGenerator) -> Schema {
    json!({"type":"string","pattern":"^/[^\\u0000]*$"}).try_into().expect("path schema")
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config { #[schemars(schema_with = "absolute_path_schema")] pub database_path: String }

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    trace_id: crate::TraceId,
    protocol: String, version: u32, operation: String,
    input: serde_json::Map<String, Value>, config: Config,
    request_id: Option<String>, #[serde(default)] output_targets: Vec<crate::output::Target>, #[serde(default)] result_delivery: crate::output::ResultDelivery,
}
pub struct Request { pub trace_id: crate::TraceId,
    pub database_path: PathBuf,
    pub operation: Operation,
    pub output_targets: Vec<crate::output::Target>, pub result_delivery: crate::output::ResultDelivery,
}
impl Request {
    pub fn parse(raw: Value) -> Result<Self> {
        crate::correlation::required_trace(&raw)?;
        for field in ["request_id", "output_targets", "result_delivery"] {
            if raw.get(field).is_some_and(Value::is_null) { return Err(Invalid("optional outer fields cannot be null")); }
        }
        let envelope: Envelope = serde_json::from_value(raw).map_err(|_| Invalid("invalid request shape"))?;
        if envelope.protocol != PROTOCOL || envelope.version != 1 { return Err(Invalid("unsupported protocol or version")); }
        let database_path = PathBuf::from(envelope.config.database_path);
        if !database_path.is_absolute() || database_path.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(Invalid("config.database_path must be absolute and NUL-free"));
        }
        if envelope.request_id.as_ref().is_some_and(|s| s.is_empty() || s.len() > MAX_ID) { return Err(Invalid("invalid request_id")); }
        crate::output::validate_targets(&envelope.output_targets)?;
        let mut input = envelope.input;
        if input.contains_key("op") { return Err(Invalid("input must not contain op")); }
        input.insert("op".into(), Value::String(envelope.operation));
        let operation = serde_json::from_value(Value::Object(input)).map_err(|_| Invalid("invalid operation input"))?;
        Ok(Self { trace_id: envelope.trace_id, database_path, operation, output_targets:envelope.output_targets, result_delivery:envelope.result_delivery })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnderstandingType { Consolidation }
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "RawCoverage")]
pub struct Coverage { pub through_ordinal: Revision, pub through_interaction_id: Option<Id> }
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCoverage { through_ordinal: Revision, through_interaction_id: Option<Id> }
impl TryFrom<RawCoverage> for Coverage {
    type Error = &'static str;
    fn try_from(raw: RawCoverage) -> std::result::Result<Self, Self::Error> {
        if (raw.through_ordinal.0 == 0) != raw.through_interaction_id.is_none() {
            return Err("coverage boundary relationship is invalid");
        }
        Ok(Self { through_ordinal: raw.through_ordinal, through_interaction_id: raw.through_interaction_id })
    }
}
impl JsonSchema for Coverage {
    fn schema_name() -> std::borrow::Cow<'static, str> { "Coverage".into() }
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json!({"oneOf":[
            {"type":"object","additionalProperties":false,"properties":{
                "through_ordinal":{"const":0},"through_interaction_id":{"type":"null"}
            },"required":["through_ordinal"]},
            {"type":"object","additionalProperties":false,"properties":{
                "through_ordinal":{"type":"integer","minimum":1,"maximum":i64::MAX},
                "through_interaction_id":generator.subschema_for::<Id>()
            },"required":["through_ordinal","through_interaction_id"]}
        ]}).try_into().expect("coverage schema")
    }
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: Id, pub scope_id: Id, pub understanding_type: UnderstandingType,
    #[schemars(range(min = 1))]
    #[serde(deserialize_with="positive_revision")] pub revision: i64, pub content: Content, pub coverage: Coverage, pub created_at: String,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InitResult { pub format: String, pub schema_version: u32 }
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordResult { pub understanding: Record }
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CurrentResult { #[serde(deserialize_with="Option::deserialize")] pub understanding: Option<Record> }
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListResult {
    #[schemars(length(max = 1000))]
    pub understandings: Vec<Record>, pub next_after_revision: Option<Revision>,
}
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub enum OperationResult { Init(InitResult), Record(RecordResult), Current(CurrentResult), List(ListResult) }

// Names, input types and successful result types are maintained together.
macro_rules! operations {
    ($($variant:ident ($name:literal) { $($(#[$attr:meta])* $field:ident : $ty:ty),* } => $result:ty),* $(,)?) => {
        #[derive(Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "op", deny_unknown_fields)]
        pub enum Operation {
            $(#[serde(rename = $name)] $variant { $($(#[$attr])* $field: $ty),* }),*
        }
        pub fn result_schema(name: &str) -> Value {
            match name {
                $($name => serde_json::to_value(schemars::schema_for!($result)).expect("result schema")),*,
                _ => panic!("operation definition missing result schema"),
            }
        }
    };
}
operations! {
    DatabaseInit ("database_init") { #[serde(default)] create_only: bool } => InitResult,
    Publish ("publish") { scope_id: Id, understanding_type: UnderstandingType, expected_revision: Revision, content: Content, coverage: Coverage } => RecordResult,
    Current ("current") { scope_id: Id, understanding_type: UnderstandingType } => CurrentResult,
    Get ("get") { understanding_id: Id } => RecordResult,
    List ("list") { scope_id: Id, understanding_type: UnderstandingType, after_revision: Revision, limit: PageSize } => ListResult,
}


#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Publication { pub understanding_id: Id, pub revision: Revision }
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransactionSettlement { Unconfirmed, Committed }
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Effects {
    pub transaction: TransactionSettlement,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
}

fn positive_revision<'de,D:serde::Deserializer<'de>>(deserializer:D)->std::result::Result<i64,D::Error> {
 let revision=i64::deserialize(deserializer)?;
 if revision<1 {return Err(serde::de::Error::custom("invalid record revision"));}
 Ok(revision)
}

/// Public operation envelopes projected from Wire's actual input and config types.
pub fn request_schema() -> serde_json::Value {
    crate::schemas::operation_requests::<Operation, Config>()
}

impl crate::validation::Validate for RecordResult {
 fn validate(&self)->std::result::Result<(),crate::validation::Invalid>{
  let r=&self.understanding;
  if r.revision<1||r.id.0.is_empty()||r.scope_id.0.is_empty()||r.content.0.trim().is_empty()||r.content.0.len()>MAX_CONTENT
   ||r.coverage.through_ordinal.0<0||(r.coverage.through_ordinal.0==0)!=r.coverage.through_interaction_id.is_none(){return Err(crate::validation::Invalid("invalid Understanding publication"));}
  Ok(())
 }
}
