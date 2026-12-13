//! Shared executable shapes and structural checks; no storage access.
use crate::validation::Invalid;
#[path="recorded_calls.rs"] mod recorded_calls;
pub use recorded_calls::*;
pub use mrc_wire_provider::turn::recorded_call_items;
type Result<T> = std::result::Result<T, Invalid>;
use serde::Deserialize;
pub const MAX_REQUEST:usize=128*1024*1024;
pub const MAX_RESPONSE:usize=128*1024*1024;
#[derive(Debug,serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryNote {
    pub ordinal:u64, pub id:String, pub history_note:Option<String>, pub outcome:Option<String>,
}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryWindowResult {
    pub scope_id:String, pub through_ordinal:u64, pub recent_after:u64, pub notes:Vec<HistoryNote>,
}
pub const DATABASE_SCHEMA_VERSION:u32=13;
pub const COMPONENT: &str = "mrc-state";
pub const PROTOCOL: &str = "mrc-component";
pub const DESCRIPTION: &str = "Durable scoped or standalone interaction history and evidence; read-only legacy exports.";

/// Submission provenance, independent of provider conversation roles or OS identity.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="kind", rename_all="snake_case", deny_unknown_fields)]
pub enum Actor {
    User {},
    Model { #[serde(deserialize_with="actor_identifier")] #[schemars(length(min=1), pattern("^[^\\u0000]*$"))] id: String },
}
impl Default for Actor { fn default() -> Self { Self::User {} } }
fn actor_identifier<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let id = String::deserialize(d)?;
    identifier(&id).map_err(serde::de::Error::custom)?;
    Ok(id)
}

#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub database_path: String,
    /// SQLite lock wait per operation, in milliseconds; zero disables waiting.
    #[serde(default = "default_busy_timeout_ms", deserialize_with = "deserialize_busy_timeout_ms")]
    #[schemars(range(max=2147483647u32))]
    pub busy_timeout_ms: u32,
}
pub const DEFAULT_BUSY_TIMEOUT_MS: u32 = 10_000;
pub(crate) fn default_busy_timeout_ms() -> u32 { DEFAULT_BUSY_TIMEOUT_MS }
pub(crate) fn deserialize_busy_timeout_ms<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u32, D::Error> {
    let value = u32::deserialize(d)?;
    if value > i32::MAX as u32 { return Err(serde::de::Error::custom("busy_timeout_ms must be 0..2147483647")); }
    Ok(value)
}

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    trace_id: crate::TraceId,
    protocol: String, version: u32, operation: String, input: serde_json::Map<String, serde_json::Value>,
    config: Config, request_id: Option<String>, #[serde(default)] output_targets: Vec<crate::output::Target>, #[serde(default)] result_delivery: crate::output::ResultDelivery,
}
pub struct Request { pub trace_id: crate::TraceId, pub database_path: String, pub busy_timeout_ms: u32, pub operation: Operation, pub output_targets: Vec<crate::output::Target>, pub result_delivery: crate::output::ResultDelivery }
impl Request {
    pub fn parse(raw: serde_json::Value) -> Result<Self> {
        crate::correlation::required_trace(&raw)?;
        for field in ["request_id", "output_targets", "result_delivery"] {
            if raw.get(field).is_some_and(serde_json::Value::is_null) { return Err(Invalid("optional outer fields cannot be null")); }
        }
        validate_required_data(&raw)?;
        let envelope: Envelope = serde_json::from_value(raw).map_err(|_| Invalid("invalid request shape"))?;
        if envelope.protocol != PROTOCOL || envelope.version != 1 { return Err(Invalid("unsupported protocol or version")); }
        if !std::path::Path::new(&envelope.config.database_path).is_absolute() || envelope.config.database_path.contains('\0') {
            return Err(Invalid("config.database_path must be absolute"));
        }
        if envelope.config.busy_timeout_ms > i32::MAX as u32 {
            return Err(Invalid("config.busy_timeout_ms must be 0..2147483647"));
        }
        if envelope.request_id.as_ref().is_some_and(|s| s.is_empty() || s.len() > 256) { return Err(Invalid("invalid request_id")); }
        crate::output::validate_targets(&envelope.output_targets)?;
        let mut input = envelope.input;
        if input.contains_key("op") { return Err(Invalid("input must not contain op")); }
        input.insert("op".into(), serde_json::Value::String(envelope.operation));
        let operation: Operation = serde_json::from_value(serde_json::Value::Object(input)).map_err(|_| Invalid("invalid operation input"))?;
        operation.validate()?;
        Ok(Self { trace_id: envelope.trace_id, database_path: envelope.config.database_path, busy_timeout_ms: envelope.config.busy_timeout_ms, operation, output_targets:envelope.output_targets, result_delivery:envelope.result_delivery })
    }
}
pub use crate::validation::identifier;
pub fn page(limit: usize) -> Result<()> {
    if !(1..=1000).contains(&limit) { return Err(Invalid("limit must be 1..1000")); }
    Ok(())
}

#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="op", rename_all="snake_case", deny_unknown_fields)]
pub enum Operation {
    /// Allocate an independent history identity; no Goal or history write.
    ScopeCreate {},
    DatabaseInit { #[serde(default)] create_only: bool },
    /// Inspect the configured path without creating or modifying a database.
    DatabaseStatus {},
    DatabaseExportQueues { after_goal:Option<String>, limit:usize },
    DatabaseExportGoals { after_id:Option<String>, limit:usize },
    /// Explicit legacy export, only on a version-7 database. No active registry API.
    DatabaseExportRuntimes {},
    DatabaseMigrate { runtime_references: Vec<super::submit::RuntimeMapping> },
    /// Metadata only; never transfers retained content or evidence.
    TraceList { trace_id: crate::TraceId, after_id: Option<String>, limit: usize },
    /// Fixed head, recent raw interval and preceding notes, all from one read transaction.
    HistoryWindow { scope_id:String, after_ordinal:i64, recent:u64, notes:u64 },
    HistoryList { #[serde(default,skip_serializing_if="Option::is_none")] actor: Option<Actor>, scope_id: String, after_ordinal: i64, through_ordinal: Option<i64>, limit: usize },
    InteractionInspect { interaction_id: String, scope_id: Option<String> },
    InteractionCalls { query:CallQuery },
    InteractionRead { interaction_id: String, scope_id: Option<String>, field: InteractionField,
        #[schemars(length(min=64,max=64),pattern("^[0-9a-f]{64}$"))] expected_version: String,
        #[schemars(range(max=9223372036854775806u64))] offset: u64,
        #[schemars(range(min=1,max=65536))] max_bytes: usize },
    TraceRead { trace_id: crate::TraceId, after_id: Option<String>, limit: usize },
    InteractionRecord { #[serde(default)] actor: Actor, scope_id: Option<String>, expected_history_head: Option<i64>, #[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] input: serde_json::Value, #[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] execution: serde_json::Value, settlement: Option<Settlement> },
    InteractionAppend { interaction_id: String, scope_id: Option<String>, expected_conversation_count: usize, expected_evidence_count: usize, conversation: Vec<Content>, evidence: Vec<Evidence>, completion: Option<Completion> },
    /// Read retained fields without transferring execution receipts when explicitly omitted.
    InteractionGet { interaction_id: String, scope_id: Option<String>, #[serde(default,skip_serializing_if="HistoryProjection::is_full")] projection:HistoryProjection, #[serde(default = "include_evidence_default")] include_evidence: bool },
    InteractionRecover { trace_id: crate::TraceId, scope_id: String },
    InteractionSettle { interaction_id: String, scope_id: Option<String>, settlement: Settlement },
    /// Lightweight count and optional page reference within a pinned history interval.
    HistoryIndex { #[serde(default,skip_serializing_if="Option::is_none")] actor: Option<Actor>, scope_id: String, after_ordinal: i64, through_ordinal: Option<i64>, offset: Option<usize> },
    /// Read a bounded page of retained history, without preparing model context.
    HistoryRead { #[serde(default,skip_serializing_if="Option::is_none")] actor: Option<Actor>, scope_id: String, after_ordinal: i64, through_ordinal: Option<i64>, limit: usize, #[serde(default = "include_evidence_default")] include_evidence: bool, #[serde(default,skip_serializing_if="HistoryProjection::is_full")] projection: HistoryProjection },
}
fn include_evidence_default() -> bool { true }
/// Explicit transfer view. Retained originals are never changed by a projection.
#[derive(Default,Clone,Copy,PartialEq,Eq,serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum HistoryProjection { #[default] Full, ConversationV1 }
impl HistoryProjection { pub fn is_full(&self)->bool { *self==Self::Full } }
#[derive(Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Outcome { Completed, Failed, Cancelled, Limit, Unknown }
#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Completion { #[serde(default,skip_serializing_if="Option::is_none")] pub history_note:Option<String>, pub outcome: Outcome, #[schemars(required)] pub response: serde_json::Value }
#[derive(Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Evidence { pub source: EvidenceSource, #[schemars(required)] pub data: serde_json::Value }
#[derive(Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum EvidenceSource { Turn, Execute, Artifact }
#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settlement { #[serde(default,skip_serializing_if="Option::is_none")] pub history_note:Option<String>, pub outcome: Outcome, pub conversation: Vec<Content>, #[schemars(required)] pub response: serde_json::Value }
#[derive(Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(tag="kind", rename_all="snake_case", deny_unknown_fields)]
pub enum Content {
    Message { #[serde(default,skip_serializing_if="Option::is_none")] steering_after_calls:Option<usize>, role: Role, #[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] content: serde_json::Value },
    Reasoning { #[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] content: serde_json::Value },
    ToolCall { call_id: String, name: String, #[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] arguments: serde_json::Value },
    ToolResult { #[serde(default,skip_serializing_if="Option::is_none")] recorded_at_ms:Option<u64>, call_id: String, #[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] result: serde_json::Value },
    Continuation { provider: String, #[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] data: serde_json::Value },
}
#[derive(Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Role { User, Assistant, Developer }
impl Settlement {
    fn validate(&self) -> Result<()> {
        validate_conversation(&self.conversation)
    }
}
fn validate_conversation(conversation: &[Content]) -> Result<()> {
        for item in conversation {
            match item {
                Content::ToolCall { call_id, name, .. } => { content_identifier(call_id)?; content_identifier(name)?; }
                Content::ToolResult { call_id, .. } => content_identifier(call_id)?,
                Content::Continuation { provider, .. } => identifier(provider)?,
                _ => {}
            }
        }
        Ok(())
}
// Provider call IDs/names are content, not State scope/record selectors. Their
// byte bound is the complete request/record bound, matching Run's public data.
fn content_identifier(value:&str)->Result<()> {
    if value.is_empty()||value.contains('\0') {return Err(Invalid("invalid content identifier"));}
    Ok(())
}
impl Operation {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::InteractionRecord { scope_id, expected_history_head, settlement, .. } => {
                if scope_id.is_some() != expected_history_head.is_some() || expected_history_head.is_some_and(|n|n<0) {return Err(Invalid("scoped admission requires expected_history_head; standalone admission omits it"));}
                if let Some(id)=scope_id { identifier(id)?; }
                if let Some(settlement)=settlement { settlement.validate()?; }
            }
            Self::InteractionAppend { interaction_id, scope_id, conversation, .. } => {
                identifier(interaction_id)?;
                if let Some(id)=scope_id { identifier(id)?; }
                validate_conversation(conversation)?;
            }
            Self::InteractionInspect { interaction_id, scope_id } | Self::InteractionGet { interaction_id, scope_id, .. } | Self::InteractionSettle { interaction_id, scope_id, .. } => {
                identifier(interaction_id)?;
                if let Some(id)=scope_id { identifier(id)?; }
                if let Self::InteractionSettle { settlement, .. }=self { settlement.validate()?; }
            }
            Self::InteractionRecover {scope_id,..} => identifier(scope_id)?,
            Self::HistoryWindow { scope_id, after_ordinal, recent, notes } => {
                identifier(scope_id)?;
                if *after_ordinal < 0 || *recent > 1000 || *notes > 1000 {return Err(Invalid("invalid history window"));}
            }
            Self::HistoryIndex { scope_id, after_ordinal, through_ordinal, .. } => {
                identifier(scope_id)?;
                if *after_ordinal < 0 || through_ordinal.is_some_and(|end| end < *after_ordinal) { return Err(Invalid("invalid history interval")); }
            }
            Self::HistoryList { scope_id, after_ordinal, through_ordinal, limit, .. } | Self::HistoryRead { scope_id, after_ordinal, through_ordinal, limit, .. } => {
                identifier(scope_id)?; page(*limit)?;
                if *after_ordinal<0 || through_ordinal.is_some_and(|end|end<*after_ordinal) { return Err(Invalid("invalid history interval")); }
            }
            Self::DatabaseExportQueues {after_goal,limit}=>{if let Some(id)=after_goal{identifier(id)?;}page(*limit)?;},
            Self::DatabaseExportGoals {after_id,limit}=>{if let Some(id)=after_id{identifier(id)?;}page(*limit)?;},
            Self::DatabaseExportRuntimes {} => {},
            Self::DatabaseMigrate { runtime_references } => {
                let mut ids=std::collections::HashSet::new();let mut refs=std::collections::HashSet::new();
                for r in runtime_references {identifier(&r.id)?;r.expected_definition.validate()?;super::submit::runtime_reference(&r.runtime_ref)?;if !ids.insert(&r.id)||!refs.insert(&r.runtime_ref){return Err(Invalid("duplicate migration mapping"));}}
            }
            Self::InteractionCalls {query}=>query.validate()?,
            Self::InteractionRead { interaction_id, scope_id, expected_version, offset, max_bytes, .. } => {
                identifier(interaction_id)?;
                if let Some(scope)=scope_id { identifier(scope)?; }
                read_version(expected_version)?;
                if *offset > i64::MAX as u64 - 1 || !(1..=MAX_INTERACTION_CHUNK).contains(max_bytes) { return Err(Invalid("invalid interaction byte range")); }
            }
            Self::TraceList { after_id, limit, .. } | Self::TraceRead { after_id, limit, .. } => {if let Some(id)=after_id {identifier(id)?;} page(*limit)?;}
            Self::ScopeCreate {} | Self::DatabaseInit { .. } | Self::DatabaseStatus {} => {}
        }
        Ok(())
    }
}
fn validate_required_data(raw:&serde_json::Value)->Result<()> {
    let input=&raw["input"];
    let require=|object:&serde_json::Value,fields:&[&str]|->Result<()> {
        if fields.iter().any(|field| object.get(field).is_none()) { return Err(Invalid("missing required data field")); }
        Ok(())
    };
    if raw["operation"]=="interaction_record" {require(input,&["input","execution"])?;}
    if raw["operation"]=="interaction_append" {
        if let Some(completion)=input.get("completion").filter(|v|!v.is_null()) { require(completion,&["response"])?; }
        if let Some(evidence)=input["evidence"].as_array() { for item in evidence { require(item,&["data"])?; } }
        validate_content_fields(&input["conversation"], &require)?;
    }
    if let Some(settlement)=input.get("settlement").filter(|v|!v.is_null()) {
        require(settlement,&["response","conversation"])?;
        validate_content_fields(&settlement["conversation"], &require)?;
    }
    Ok(())
}

fn validate_content_fields(items:&serde_json::Value, require:&impl Fn(&serde_json::Value,&[&str])->Result<()>) -> Result<()> {
    if let Some(items)=items.as_array() {
        for item in items {
            let fields:&[&str]=match item["kind"].as_str() {
                Some("message"|"reasoning")=>&["content"], Some("tool_call")=>&["arguments"],
                Some("tool_result")=>&["result"], Some("continuation")=>&["data"], _=>&[],
            };
            require(item,fields)?;
        }
    }
    Ok(())
}


#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Lifecycle { Pending, Settled }
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_interaction_fields)]
pub struct Interaction {
 #[serde(default,skip_serializing_if="Option::is_none")] pub history_note:Option<String>,
 pub actor:Actor,
 pub id:String,#[serde(deserialize_with="Option::deserialize")] pub scope_id:Option<String>,#[serde(deserialize_with="Option::deserialize")] pub ordinal:Option<i64>,#[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] pub input:serde_json::Value,#[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] pub execution:serde_json::Value,
 pub lifecycle:Lifecycle,#[serde(deserialize_with="Option::deserialize")] pub outcome:Option<Outcome>,#[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] pub conversation:serde_json::Value,#[serde(deserialize_with="serde_json::Value::deserialize")] #[schemars(required)] pub response:serde_json::Value,
 #[serde(deserialize_with="Option::deserialize")] pub legacy:Option<serde_json::Value>,pub created_at:String,#[serde(deserialize_with="Option::deserialize")] pub finalized_at:Option<String>,pub evidence:Vec<Evidence>,
}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InteractionResult {
 #[serde(default,skip_serializing_if="HistoryProjection::is_full")] pub projection:HistoryProjection,
 pub interaction:Interaction,
}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryIndexResult {
    pub scope_id: String,
    pub after_ordinal: i64,
    pub through_ordinal: i64,
    pub count: usize,
    pub entry: Option<HistoryPageRef>,
}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryPageRef { pub id: String, pub ordinal: i64 }
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_history_fields)]
pub struct HistoryResult {#[serde(default,skip_serializing_if="HistoryProjection::is_full")] pub projection:HistoryProjection,pub scope_id:String,pub entries:Vec<Interaction>,pub through_ordinal:i64,#[serde(deserialize_with="Option::deserialize")] pub next_after_ordinal:Option<i64>}
// Required nullable fields retain Option's null schema while matching Serde's
// explicit deserialize_with requirement that the property be present.
fn required_interaction_fields(schema: &mut schemars::Schema) {
 let required = schema.ensure_object().entry("required").or_insert(serde_json::json!([])).as_array_mut().expect("required fields");
 for field in ["scope_id", "ordinal", "outcome", "legacy", "finalized_at"] {
  if !required.contains(&serde_json::json!(field)) { required.push(serde_json::json!(field)); }
 }
}
fn required_history_fields(schema: &mut schemars::Schema) {
 let required = schema.ensure_object().entry("required").or_insert(serde_json::json!([])).as_array_mut().expect("required fields");
 required.push(serde_json::json!("next_after_ordinal"));
}
impl crate::validation::Validate for Interaction {
 fn validate(&self)->Result<()> {
  identifier(&self.id)?;
  if let Some(scope)=&self.scope_id {identifier(scope)?; if self.ordinal.is_none_or(|n|n<1) {return Err(Invalid("invalid interaction ordinal"));}}
  else if self.ordinal.is_some() {return Err(Invalid("unassociated interaction has ordinal"));}
  match self.lifecycle {
   Lifecycle::Pending if self.outcome.is_some() || self.finalized_at.is_some() || !self.response.is_null()=>return Err(Invalid("invalid pending interaction")),
   Lifecycle::Settled if self.legacy.is_none() && (self.outcome.is_none() || self.finalized_at.is_none() || !self.conversation.is_array())=>return Err(Invalid("invalid settled interaction")),
   _=>(),
  }
  if self.legacy.as_ref().is_some_and(|v|!v.is_object()) {return Err(Invalid("invalid retained legacy shape"));}
  if !self.conversation.is_null() && !self.conversation.is_array() {return Err(Invalid("invalid conversation shape"));}
  if self.legacy.is_none() && !self.conversation.is_null() {
   let conversation:Vec<Content>=serde_json::from_value(self.conversation.clone()).map_err(|_|Invalid("invalid conversation item shape"))?;
   validate_conversation(&conversation)?;
  }
  Ok(())
 }
}
pub fn interaction_result(value:serde_json::Value)->Result<InteractionResult> {
 let result:InteractionResult=serde_json::from_value(value).map_err(|_|Invalid("invalid interaction result shape"))?;
 crate::validation::Validate::validate(&result.interaction)?; Ok(result)
}
pub fn history_result(value:serde_json::Value)->Result<HistoryResult> {
 let result:HistoryResult=serde_json::from_value(value).map_err(|_|Invalid("invalid history result shape"))?;
 identifier(&result.scope_id)?;
 if result.through_ordinal<0 || result.next_after_ordinal.is_some_and(|n|n<0) {return Err(Invalid("invalid history ordinal"));}
 for entry in &result.entries {crate::validation::Validate::validate(entry)?;}
 Ok(result)
}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Receipt {pub interaction_id:String,pub conversation_count:usize,pub evidence_count:usize,pub lifecycle:Lifecycle}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReceiptResult {pub receipt:Receipt}
pub fn receipt_result(value:serde_json::Value)->Result<ReceiptResult> {
 let result:ReceiptResult=serde_json::from_value(value).map_err(|_|Invalid("invalid receipt shape"))?;
 identifier(&result.receipt.interaction_id)?;Ok(result)
}

/// Public operation envelopes projected from Wire's actual input and config types.
pub fn request_schema() -> serde_json::Value {
    crate::schemas::operation_requests::<Operation, Config>()
}

/// Known active-path products derive from the exact records consumed by Run/Context.
/// Unmigrated storage operations keep their existing object product contract.
pub fn response_schema() -> serde_json::Value {
    let mut schema = crate::schemas::product();
    let interaction = crate::schemas::generated::<InteractionResult>();
    schema["x-mrc-operation-results"] = serde_json::json!({
        "scope_create":crate::schemas::generated::<ScopeResult>(),
        "interaction_record":interaction,"interaction_get":interaction,"interaction_settle":interaction,
        "interaction_append":crate::schemas::generated::<ReceiptResult>(),
        "history_read":crate::schemas::generated::<HistoryResult>(),
        "history_window":crate::schemas::generated::<HistoryWindowResult>(),
        "history_list":crate::schemas::generated::<HistoryListResult>(),
        "trace_list":crate::schemas::generated::<Page<InteractionSummary>>(),
        "interaction_inspect":crate::schemas::generated::<InteractionInspectResult>(),
        "interaction_calls":crate::schemas::generated::<CallPage>(),
        "interaction_read":crate::schemas::generated::<InteractionChunk>(),
        "history_index":crate::schemas::generated::<HistoryIndexResult>(),
        "database_export_queues":crate::schemas::generated::<super::queue::ExportResult>(),
        "database_export_goals":crate::schemas::generated::<Page<super::goal::Goal>>(),
        "database_export_runtimes":crate::schemas::generated::<LegacyRuntimesResult>(),
        "database_init":crate::schemas::generated::<DatabaseResult>(),
        "database_status":crate::schemas::generated::<DatabaseStatusResult>(),
        "database_migrate":crate::schemas::generated::<DatabaseResult>(),
        "interaction_recover":crate::schemas::generated::<RecoveryResult>(),
        "trace_read":crate::schemas::generated::<Page<Interaction>>()});
    schema
}

#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LegacyRuntimesResult {pub runtimes:Vec<super::submit::LegacyRuntime>}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_page_cursor)]
pub struct Page<T> {
 pub entries:Vec<T>,
 #[serde(deserialize_with="Option::deserialize")]
 pub next_after_id:Option<String>,
}

fn required_page_cursor(schema:&mut schemars::Schema) {
 // `schemars(required)` on Option removes null from its value schema. The
 // protocol requires the field to be present, but null means the final page.
 let required=schema.ensure_object().entry("required").or_insert(serde_json::json!([])).as_array_mut().expect("required fields");
 if !required.contains(&serde_json::json!("next_after_id")){required.push(serde_json::json!("next_after_id"));}
}

#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DatabaseResult {pub format:String,pub schema_version:u32}

#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DatabaseStatusResult {pub exists:bool}

#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScopeResult {#[schemars(with="crate::TraceId")] pub scope_id:String}
impl crate::validation::Validate for ScopeResult {
 fn validate(&self)->Result<()> {
  self.scope_id.parse::<crate::TraceId>().map_err(|_|Invalid("invalid allocated scope UUID"))?;
  Ok(())
 }
}

/// Explicit recovery acknowledgement; never asserts that the old process stopped.
#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecoveryResult { pub trace_id: crate::TraceId, pub scope_id: String, pub interaction_id: Option<String> }
impl crate::validation::Validate for RecoveryResult {
 fn validate(&self)->Result<()> {
  identifier(&self.scope_id)?;
  if let Some(id)=&self.interaction_id {identifier(id)?;}
  Ok(())
 }
}


/// Byte-addressable JSON fields, not storage column names or arbitrary JSON paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum InteractionField { Input, Execution, Conversation, Response, Evidence, Legacy }
pub const INTERACTION_FIELDS: [InteractionField; 6] = [InteractionField::Input, InteractionField::Execution, InteractionField::Conversation, InteractionField::Response, InteractionField::Evidence, InteractionField::Legacy];
pub const MAX_INTERACTION_CHUNK: usize = 65536;
#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InteractionFieldSize { pub field: InteractionField, pub total_bytes: u64 }
#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_summary_fields)]
pub struct InteractionSummary {
    #[serde(default,skip_serializing_if="Option::is_none")] pub history_note:Option<String>,
    pub id: String, #[serde(deserialize_with="Option::deserialize")] pub scope_id: Option<String>, #[serde(deserialize_with="Option::deserialize")] pub ordinal: Option<i64>, pub actor: Actor,
    #[serde(deserialize_with="Option::deserialize")] pub trace_id: Option<crate::TraceId>, pub lifecycle: Lifecycle, #[serde(deserialize_with="Option::deserialize")] pub outcome: Option<Outcome>,
    pub created_at: String, #[serde(deserialize_with="Option::deserialize")] pub finalized_at: Option<String>,
    pub version: String, pub fields: Vec<InteractionFieldSize>,
}
#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InteractionInspectResult { pub interaction: InteractionSummary }
#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryListResult { pub scope_id: String, pub through_ordinal: i64, pub entries: Vec<InteractionSummary>, #[serde(deserialize_with="Option::deserialize")] #[schemars(required)] pub next_after_ordinal: Option<i64> }
#[derive(serde::Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InteractionChunk {
    pub interaction_id: String, #[serde(deserialize_with="Option::deserialize")] #[schemars(required)] pub scope_id: Option<String>, pub field: InteractionField,
    pub version: String, pub offset: u64, pub next_offset: u64, pub total_bytes: u64,
    pub data_base64: String, pub eof: bool,
}
pub fn read_version(version: &str) -> Result<()> {
    if version.len()!=64 || !version.bytes().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) { return Err(Invalid("invalid State read version")); }
    Ok(())
}
impl crate::validation::Validate for InteractionSummary {
    fn validate(&self) -> Result<()> {
        identifier(&self.id)?; read_version(&self.version)?;
        if let Some(scope)=&self.scope_id { identifier(scope)?; }
        if self.scope_id.is_some()!=self.ordinal.is_some() || self.ordinal.is_some_and(|n|n<1) { return Err(Invalid("invalid interaction summary scope/ordinal")); }
        if matches!(self.lifecycle,Lifecycle::Pending) && (self.outcome.is_some() || self.finalized_at.is_some()) { return Err(Invalid("invalid pending summary")); }
        if self.fields.len()!=INTERACTION_FIELDS.len() || self.fields.iter().zip(INTERACTION_FIELDS).any(|(s,f)|s.field!=f || s.total_bytes<1) { return Err(Invalid("invalid interaction field sizes")); }
        Ok(())
    }
}
impl crate::validation::Validate for InteractionChunk {
    fn validate(&self) -> Result<()> {
        use base64::Engine;
        identifier(&self.interaction_id)?; read_version(&self.version)?;
        if let Some(scope)=&self.scope_id { identifier(scope)?; }
        if self.data_base64.len()>87384 { return Err(Invalid("interaction chunk exceeds bound")); }
        let data=base64::engine::general_purpose::STANDARD.decode(&self.data_base64).map_err(|_|Invalid("invalid interaction chunk encoding"))?;
        if self.total_bytes==0 || data.len()>MAX_INTERACTION_CHUNK || self.offset.checked_add(data.len() as u64)!=Some(self.next_offset) || self.next_offset>self.total_bytes || self.eof!=(self.next_offset==self.total_bytes) || (!self.eof && data.is_empty()) { return Err(Invalid("invalid interaction chunk range")); }
        Ok(())
    }
}

/// Structural and request/result correlation for State's bounded read products.
pub fn validate_bounded_read_result(op: &Operation, value: serde_json::Value) -> Result<()> {
    use crate::validation::Validate;
    let invalid=Invalid("State bounded read result does not match request");
    match op {
        Operation::InteractionInspect {interaction_id,scope_id} => {
            let r:InteractionInspectResult=serde_json::from_value(value).map_err(|_|invalid)?;
            r.interaction.validate()?;
            if r.interaction.id!=*interaction_id || scope_id.as_ref().is_some_and(|s|r.interaction.scope_id.as_ref()!=Some(s)) { return Err(invalid); }
        },
        Operation::InteractionCalls{query}=>{
            let r:CallPage=serde_json::from_value(value).map_err(|_|invalid)?;
            r.matches(query)?;
        },
        Operation::InteractionRead {interaction_id,scope_id,field,expected_version,offset,max_bytes} => {
            let r:InteractionChunk=serde_json::from_value(value).map_err(|_|invalid)?;
            r.validate()?;
            if r.interaction_id!=*interaction_id || scope_id.as_ref().is_some_and(|s|r.scope_id.as_ref()!=Some(s)) || r.field!=*field || r.version!=*expected_version || r.offset!=*offset { return Err(invalid); }
            let expected=(r.total_bytes-r.offset).min(*max_bytes as u64);
            if r.next_offset-r.offset!=expected { return Err(invalid); }
        },
        Operation::HistoryList {scope_id,after_ordinal,through_ordinal,limit,actor} => {
            let r:HistoryListResult=serde_json::from_value(value).map_err(|_|invalid)?;
            if r.scope_id!=*scope_id || r.through_ordinal<*after_ordinal || through_ordinal.is_some_and(|n|n!=r.through_ordinal) || r.entries.len()>*limit { return Err(invalid); }
            let mut last=*after_ordinal;
            for e in &r.entries {
                e.validate()?;
                let n=e.ordinal.ok_or(invalid)?;
                if e.scope_id.as_ref()!=Some(scope_id) || n<=last || n>r.through_ordinal || actor.as_ref().is_some_and(|a|a!=&e.actor) { return Err(invalid); }
                last=n;
            }
            if r.next_after_ordinal.is_some_and(|n|r.entries.len()!=*limit || n!=last) { return Err(invalid); }
        },
        Operation::TraceList {trace_id,after_id,limit} => {
            let r:Page<InteractionSummary>=serde_json::from_value(value).map_err(|_|invalid)?;
            if r.entries.len()>*limit { return Err(invalid); }
            let mut last=after_id.as_deref();
            for e in &r.entries {
                e.validate()?;
                if e.trace_id!=Some(*trace_id) || last.is_some_and(|id|e.id.as_str()<=id) { return Err(invalid); }
                last=Some(&e.id);
            }
            if r.next_after_id.as_deref().is_some_and(|id|r.entries.len()!=*limit || Some(id)!=last) { return Err(invalid); }
        },
        _=>return Err(Invalid("not a bounded State read")),
    }
    Ok(())
}

fn required_summary_fields(schema: &mut schemars::Schema) {
    let required=schema.ensure_object().entry("required").or_insert(serde_json::json!([])).as_array_mut().expect("required fields");
    for field in ["scope_id","ordinal","trace_id","outcome","finalized_at"] {
        if !required.contains(&serde_json::json!(field)) { required.push(serde_json::json!(field)); }
    }
}
