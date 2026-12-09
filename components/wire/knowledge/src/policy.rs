//! Shared executable shapes and structural checks; no storage access.
use crate::validation::Invalid;
type Result<T> = std::result::Result<T, Invalid>;
use serde::Deserialize;
pub const COMPONENT: &str = "mrc-policy";
pub const PROTOCOL: &str = "mrc-component";
pub const DESCRIPTION: &str = "Revisioned reusable policy/instruction documents; selection is caller-owned.";

#[derive(Debug, serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config { pub database_path: String }

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    trace_id: crate::TraceId,
    protocol: String, version: u32, operation: String, input: serde_json::Map<String, serde_json::Value>,
    config: Config, request_id: Option<String>, #[serde(default)] output_targets: Vec<crate::output::Target>, #[serde(default)] result_delivery: crate::output::ResultDelivery,
}
pub struct Request { pub trace_id: crate::TraceId, pub database_path: String, pub operation: Operation, pub output_targets: Vec<crate::output::Target>, pub result_delivery: crate::output::ResultDelivery }
impl Request {
    pub fn parse(raw: serde_json::Value) -> Result<Self> {
        crate::correlation::required_trace(&raw)?;
        for field in ["request_id", "output_targets", "result_delivery"] {
            if raw.get(field).is_some_and(serde_json::Value::is_null) { return Err(Invalid("optional outer fields cannot be null")); }
        }
        let envelope: Envelope = serde_json::from_value(raw).map_err(|_| Invalid("invalid request shape"))?;
        if envelope.protocol != PROTOCOL || envelope.version != 1 { return Err(Invalid("unsupported protocol or version")); }
        if !std::path::Path::new(&envelope.config.database_path).is_absolute() || envelope.config.database_path.contains('\0') {
            return Err(Invalid("config.database_path must be absolute"));
        }
        if envelope.request_id.as_ref().is_some_and(|s| s.is_empty() || s.len() > 256) { return Err(Invalid("invalid request_id")); }
        crate::output::validate_targets(&envelope.output_targets)?;
        let mut input = envelope.input;
        if input.contains_key("op") { return Err(Invalid("input must not contain op")); }
        input.insert("op".into(), serde_json::Value::String(envelope.operation));
        let operation: Operation = serde_json::from_value(serde_json::Value::Object(input)).map_err(|_| Invalid("invalid operation input"))?;
        operation.validate()?;
        Ok(Self { trace_id: envelope.trace_id, database_path: envelope.config.database_path, operation, output_targets:envelope.output_targets, result_delivery:envelope.result_delivery })
    }
}
pub fn identifier(value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 256 || value.contains('\0') { return Err(Invalid("identifier must be 1..256 UTF-8 bytes without NUL")); }
    Ok(())
}
pub fn page(limit: usize) -> Result<()> {
    if !(1..=1000).contains(&limit) { return Err(Invalid("limit must be 1..1000")); }
    Ok(())
}

#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="op", rename_all="snake_case", deny_unknown_fields)]
pub enum Operation {
    DatabaseInit {},
    DocumentPut { document_id: String, expected_revision: i64, title: String, content: String },
    DocumentGet { document_id: String, revision: Option<i64> },
    DocumentList { after_id: Option<String>, limit: usize },
}
impl Operation {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::DocumentPut { document_id, expected_revision, title, content } => {
                identifier(document_id)?;
                if *expected_revision < 0 || title.is_empty() || title.len() > 4096 || content.len() > 512*1024 {
                    return Err(Invalid("invalid document fields"));
                }
            }
            Self::DocumentGet { document_id, revision } => {
                identifier(document_id)?;
                if revision.is_some_and(|r| r < 1) { return Err(Invalid("revision must be positive")); }
            }
            Self::DocumentList { after_id, limit } => { page(*limit)?; if let Some(id) = after_id { identifier(id)?; } }
            Self::DatabaseInit {} => {}
        }
        Ok(())
    }
}



#[derive(Debug,serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Document {pub document_id:String,pub revision:i64,pub title:String,pub content:String,pub created_at:String}
#[derive(Debug,serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentResult {pub document:Document}
impl crate::validation::Validate for DocumentResult {
 fn validate(&self)->Result<()> {
  identifier(&self.document.document_id)?;
  if self.document.revision<1 || self.document.title.is_empty() || self.document.title.len()>4096 || self.document.content.len()>512*1024 {return Err(Invalid("invalid policy document"));}
  Ok(())
 }
}
pub fn document_result(value:serde_json::Value)->Result<DocumentResult> {
 let result:DocumentResult=serde_json::from_value(value).map_err(|_|Invalid("invalid policy result shape"))?;
 crate::validation::Validate::validate(&result)?; Ok(result)
}

/// Public operation envelopes projected from Wire's actual input and config types.
pub fn request_schema() -> serde_json::Value {
    crate::schemas::operation_requests::<Operation, Config>()
}

/// Named document products use the same shape as Context's decoder.
pub fn response_schema() -> serde_json::Value {
    let mut schema = crate::schemas::product();
    let document = crate::schemas::generated::<DocumentResult>();
    schema["x-mrc-operation-results"] = serde_json::json!({"document_get":document,"document_put":document});
    schema
}
