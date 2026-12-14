//! Prepared Run executable interface; no orchestration or process I/O.
use serde::{Serialize,Deserialize};
use serde_json::Value;
use std::path::PathBuf;
use super::artifact::{ArtifactOptions,Location};
use super::turn::{Entry,Settings};
#[path="run_rules.rs"] mod rules;
pub use rules::{request_schema,request_id_schema,INPUT_LIMIT,OUTPUT_LIMIT};
/// Terminal report fact. The owner has finished session work after an operator cancellation.
pub use crate::report::CANCEL_WORK_STOPPED;
/// Immutable ingress provenance, separate from the initiating actor.
#[derive(Default, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmissionOrigin {
    #[serde(default)] pub path: SubmissionPath,
    #[serde(default)] pub previous_trace_id: Option<crate::TraceId>,
    #[serde(default)] pub previous_interaction_id: Option<String>,
}
#[derive(Default, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case",deny_unknown_fields)]
pub enum SubmissionPath {
    #[default] Direct,
    Queue,
}
#[derive(Debug)] pub struct Rejected { pub code: &'static str, pub uncertain: bool }
impl Rejected { pub fn new(code:&'static str)->Self {Self {code,uncertain:false}} }
use super::invocation::Endpoint;
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordingConfig {
    #[serde(default)] pub submission: SubmissionOrigin,
    #[serde(default)] pub actor:super::state::Actor,
    pub state_endpoint:Endpoint,
    pub database_path:String,
    #[serde(default = "super::state::default_busy_timeout_ms", deserialize_with = "super::state::deserialize_busy_timeout_ms")]
    #[schemars(range(max=2147483647u32))]
    pub busy_timeout_ms: u32,
    pub scope:Scope,
    pub timeout_seconds:u64,
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Scope { Scoped { scope_id:String, expected_history_head:i64 }, Standalone }
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub credentials: CredentialSelection,

    #[serde(default)] pub return_context:bool,
    /// Explicit diagnostic product; normal completion does not duplicate execution evidence.
    #[serde(default)] pub include_evidence:bool,
    #[serde(flatten)]
    pub execution: ExecutionConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording: Option<RecordingConfig>,
}
pub use super::auth::CredentialSource;
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum CredentialSelection {
    Auth { source: CredentialSource },
    Snapshot { access_token: String, expires_at: u64 },
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionConfig {
    #[serde(default, skip_serializing_if = "super::turn::OutputMode::is_single")]
    pub output_mode: super::turn::OutputMode,
    pub settings: Settings,
    pub turn_endpoint: Endpoint,
    /// Complete provider Responses URL interpreted on the Turn host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_url: Option<String>,
    pub execute_endpoint: Endpoint,
    pub tool_binaries: Vec<PathBuf>,
    /// Default directory interpreted only by tools on their execution host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    #[serde(default)]
    pub runtime: super::runtime_gate::Routes,
    pub tool_config: std::collections::BTreeMap<String,serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactOptions>,
    /// Optional caller budget. Omission/null permits natural completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<usize>,
    /// Optional caller budget; Some(0) prohibits tools, None does not cap them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_calls: Option<usize>,
    /// Full native call items, including their serialized arguments.
    #[serde(default = "default_tool_call_bytes")]
    #[schemars(range(min = 1))]
    pub tool_call_bytes: usize,
    /// Number of recent call IDs automatically retained with their paired results.
    #[serde(default = "default_tool_interaction_window")]
    #[schemars(range(min = 1))]
    pub tool_interaction_window: usize,
    #[serde(default = "default_tool_result_bytes")]
    pub tool_result_bytes: usize,
    #[serde(default = "default_continuation_window")]
    pub assistant_message_window: usize,
    #[serde(default = "default_continuation_window")]
    pub reasoning_summary_window: usize,
    #[serde(default = "default_continuation_window")]
    pub encrypted_reasoning_window: usize,
    /// Offer Run's own set_reasoning_effort tool. Manual controls remain independent.
    #[serde(default = "default_dynamic_reasoning")]
    pub dynamic_reasoning: bool,
    #[serde(default)]
    pub request_timeout_seconds: u64,
    #[serde(default)]
    pub tool_timeout_seconds: u64,
}

pub fn default_tool_call_bytes() -> usize { 64 * 1024 }
pub fn default_tool_interaction_window() -> usize { 128 }
pub fn default_tool_result_bytes() -> usize { 96 * 1024 }
pub const DEFAULT_CONTINUATION_WINDOW: usize = 32;
pub fn default_continuation_window() -> usize { DEFAULT_CONTINUATION_WINDOW }
pub const DEFAULT_DYNAMIC_REASONING: bool = true;
pub const REASONING_TOOL: &str = "set_reasoning_effort";

/// This control only addresses the invoking Run.
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReasoningInput {
    pub effort: super::turn::Effort,
}
fn default_dynamic_reasoning() -> bool { DEFAULT_DYNAMIC_REASONING }

#[derive(Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
 #[serde(default,skip_serializing_if="Option::is_none")] pub history_window:Option<PreparedWindow>,
 #[serde(default,skip_serializing_if="std::collections::BTreeMap::is_empty")] pub tool_targets:std::collections::BTreeMap<String,ToolAccess>,
 pub history:Vec<Entry>, pub items:Vec<Entry>,
 /// Prepared interaction ordinal; not a model-call counter.
 #[serde(default,skip_serializing_if="Option::is_none")]
 pub turn_number:Option<u64>,
}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreparedWindow {
 #[serde(default)] pub scope_bound:bool,
 pub reader:String,pub binary:std::path::PathBuf,pub stats:super::context::WindowStats,
}
#[derive(Clone,Copy,Debug,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum ToolAccess { Required, ToolLess }
#[path="run_tool_targets.rs"]
mod tool_targets;
pub use tool_targets::{check_tool_targets, ToolTargetMismatch};
/// Emitted only after interaction admission succeeds (or stateless input is accepted).
#[derive(Serialize,Deserialize)]
pub struct InteractionAdmitted { pub turn_number:Option<u64>, #[serde(default)] pub output_format:Option<super::turn::OutputFormat> }
/// Newly supplied user messages, never replayed history.
/// `conversation.input` carries the prompt; `conversation.steering` carries persisted
/// steering incorporated into the next model invocation, not submission acknowledgments.
#[derive(Serialize,Deserialize)]
pub struct ConversationInput { pub messages:Vec<super::turn::Message> }

/// Admitted Run request. The private envelope cannot be mutated after admission.
/// Both Serde decoding and `parse` use the same rules and declared defaults.
#[derive(Serialize)]
#[serde(transparent)]
pub struct Invocation(crate::component::Request<Input,Config>);
impl Invocation {
 pub fn as_inner(&self)->&crate::component::Request<Input,Config> { &self.0 }
 pub fn into_inner(self)->crate::component::Request<Input,Config> { self.0 }
}
impl<'de> Deserialize<'de> for Invocation {
 fn deserialize<D:serde::Deserializer<'de>>(deserializer:D)->Result<Self,D::Error> {
  parse(Value::deserialize(deserializer)?).map_err(|e|serde::de::Error::custom(e.code))
 }
}
impl crate::validation::Validate for Invocation {
 fn validate(&self)->Result<(),crate::validation::Invalid> {
  // Construction establishes the named invariants; no mutable access is exposed.
  Ok(())
 }
}
pub fn parse(mut value:Value)->Result<Invocation,Rejected> {
 normalize(&mut value)?;
 let request:crate::component::Request<Input,Config> = serde_json::from_value(value)
  .map_err(|_|Rejected::new("input_invalid"))?;
 Ok(Invocation(request))
}

#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
pub struct TurnArtifact {
    pub turn: usize,
    pub turn_id: String,
    pub location: Location,
    /// Bounded reference hints, never a complete evidence claim.
    pub hints: serde_json::Value,
    pub calls: Vec<serde_json::Value>,
}
#[derive(Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResultData<R=Value,D=Value> {
    /// Effective interaction format, not the viewer's session preference.
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub output_format:Option<super::turn::OutputFormat>,
    /// The terminal assistant message explicitly declined the request.
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub refusal:Option<bool>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub carry_forward:Option<CarryForward>,
    pub result_complete: bool,
    #[schemars(pattern("^[0-9a-f]{32}$"))]
    pub run_id: String,
    pub texts: Vec<String>,
    pub turns: usize,
    pub tool_calls_completed: usize,
    /// Detailed replay and dependency payloads are opt-in, independent of completion.
    #[serde(default, deserialize_with="crate::deserialize_present", skip_serializing_if="Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub evidence: Option<Evidence>,
    #[serde(skip_serializing_if="Option::is_none")]
    pub recording: Option<R>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_details: Option<D>,
}
/// Optional detailed Run evidence. State recording and selected dependency output
/// remain independent of whether this diagnostic payload is requested.
#[derive(Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub history: Vec<Entry>,
    pub interaction_items: Vec<Entry>,
    pub supplied_history_count: usize,
    pub supplied_items_count: usize,
    pub artifacts: Vec<TurnArtifact>,
    /// Ordered validated Turn envelopes, including usage and provider details.
    pub model_responses: Vec<serde_json::Value>,
    pub execution_responses: Vec<serde_json::Value>,
}
#[derive(Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Undeliverable<R=Value> {#[schemars(extend("const" = false))] pub result_complete:bool,#[schemars(pattern("^[0-9a-f]{32}$"))] pub run_id:String,pub turns:usize,pub tool_calls_completed:usize,#[schemars(extend("const" = false))] pub history_complete:bool,#[serde(skip_serializing_if="Option::is_none")] pub recording:Option<R>}
#[derive(Serialize,Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ResponseResult<R=Value,D=Value> {Complete(ResultData<R,D>),Undeliverable(Undeliverable<R>)}
pub type Product = crate::component::Product<ResponseResult>;
impl<R:Serialize,D:Serialize> crate::validation::Validate for ResponseResult<R,D> {
 fn validate(&self)->Result<(),crate::validation::Invalid> {
  match self {Self::Complete(result)=>crate::validation::Validate::validate(result),Self::Undeliverable(result)=>{
   if result.result_complete || result.history_complete || result.run_id.len()!=32 || !result.run_id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()) {return Err(crate::validation::Invalid("invalid undeliverable result"));}
   Ok(())
  }}
 }
}
impl<R:Serialize,D:Serialize> crate::validation::Validate for ResultData<R,D> {
 fn validate(&self)->Result<(),crate::validation::Invalid> {
  use crate::validation::Invalid;
  if self.run_id.len()!=32 || !self.run_id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()) {return Err(Invalid("invalid run id"));}
  if self.result_complete && (self.turns == 0 || self.texts.is_empty()) {return Err(Invalid("invalid completed Run result"));}

  if let Some(carry)=&self.carry_forward {if !self.result_complete{return Err(Invalid("incomplete result cannot carry continuation"));}crate::validation::Validate::validate(carry)?;}
  if let Some(evidence)=&self.evidence {for entry in evidence.history.iter().chain(&evidence.interaction_items) {entry.validate()?;}}
  Ok(())
 }
}

pub fn normalize(value:&mut Value)->Result<(),Rejected> {
 rules::normalize(value)?;
 let settings:Settings=serde_json::from_value(value["config"]["settings"].clone()).map_err(|_|Rejected::new("input_invalid"))?;
 crate::validation::Validate::validate(&settings).map_err(|_|Rejected::new("input_invalid"))?;
 if let Some(window)=value["input"].get("history_window") {
  let window:PreparedWindow=serde_json::from_value(window.clone()).map_err(|_|Rejected::new("input_invalid"))?;
  use super::turn::{ToolChoice,ToolChoiceMode};
  let available=match &settings.tool_choice {
   None|Some(ToolChoice::Mode(ToolChoiceMode::Auto|ToolChoiceMode::Required))=>true,
   Some(ToolChoice::Mode(ToolChoiceMode::None))=>false,
   Some(ToolChoice::Function{function})=>function==&window.reader,
   Some(ToolChoice::Allowed{allowed})=>allowed.tools.contains(&window.reader),
  };
  // Run needs another turn after a tool request before it executes the tools.
  if value["config"].get("max_tool_calls").and_then(Value::as_u64)==Some(0)
    || value["config"].get("max_turns").and_then(Value::as_u64)==Some(1) || !available {
   return Err(Rejected::new("history_reader_unusable"));
  }
 }
 Ok(())
}

/// Contents of recording and failure details are owned by the emitting Run;
/// the public product structure is derived from the shared interface types.
pub fn product_schema() -> Value { crate::schemas::generated::<Product>() }

pub fn validate_execution(config:&ExecutionConfig)->Result<(),crate::validation::Invalid> {
    if let Some(path)=&config.workdir {super::invocation::absolute(path)?;}
 rules::validate_execution(&mut serde_json::to_value(config).map_err(|_|crate::validation::Invalid("invalid execution selection"))?)
  .map_err(|_|crate::validation::Invalid("invalid execution selection"))?;
 crate::validation::Validate::validate(&config.settings)
}

/// Run's retained State settlement, not a claim that stdout reached the client.
/// `texts` are turn outputs in order, including an empty terminal output; only a successful `final`
/// summary's last text is the terminal answer. Earlier texts are execution
/// evidence, not later conversational replies.
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedResponse {
 #[serde(default,skip_serializing_if="Option::is_none")] pub facts:Option<RecordingFacts>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub refusal:Option<bool>,
 pub run_id:String,
 pub summary:RecordedSummary,
 pub output_delivery:String,
}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedSummary {
 pub version:u8,
 pub status:String,
 pub texts:Vec<String>,
 pub turns:usize,
 pub tool_calls_completed:usize,
 pub error:Option<String>,
 pub effects_uncertain:bool,
 #[serde(default,skip_serializing_if="Option::is_none")] pub error_details:Option<Value>,
}
/// Small values known at admission and settlement. Historical outcomes and
/// counts stay in their original fields. Absence of a receipt is not a zero.
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordingFacts {
 pub trace_id: super::TraceId,
 #[serde(skip_serializing_if="Option::is_none")] pub workdir:Option<String>,
 #[serde(skip_serializing_if="Option::is_none")] pub reported_file_paths:Option<usize>,
 pub incomplete:bool,
}
/// Readable subset of the recorded summary. Omit unknowns, text and report bodies.
#[derive(Serialize,schemars::JsonSchema)]
pub struct InteractionFacts {
 pub turns:usize,
 pub tool_calls_completed:usize,
 #[serde(skip_serializing_if="Option::is_none")] pub error:Option<String>,
 #[serde(skip_serializing_if="Option::is_none")] pub stage:Option<String>,
 #[serde(skip_serializing_if="std::ops::Not::not")] pub effects_uncertain:bool,
 #[serde(skip_serializing_if="Option::is_none")] pub workdir:Option<String>,
 #[serde(skip_serializing_if="Option::is_none")] pub reported_file_paths:Option<usize>,
 #[serde(skip_serializing_if="std::ops::Not::not")] pub incomplete:bool,
}
impl RecordedResponse {
 pub fn interaction_facts(&self)->InteractionFacts{
    let f=self.facts.as_ref();
    InteractionFacts {turns:self.summary.turns,tool_calls_completed:self.summary.tool_calls_completed,
        error:self.summary.error.clone(),effects_uncertain:self.summary.effects_uncertain,
        stage:self.summary.error_details.as_ref().and_then(|d|d["stage"].as_str()).map(str::to_owned),
        workdir:f.and_then(|v|v.workdir.clone()),reported_file_paths:f.and_then(|v|v.reported_file_paths),
        incomplete:f.is_some_and(|v|v.incomplete)}
 }
 /// The reserved note is separate only when a final Run recorded that same note.
 /// Never reinterpret a refusal, plain answer, unrelated JSON or nested fields.
 pub fn conversation_answer(&self,note:Option<&str>)->Option<String>{
  if self.summary.status!="final"{return None}
  let text=self.summary.texts.last()?;
  if self.refusal!=Some(true)
    && let Some(note)=note.filter(|s|!s.trim().is_empty())
    && let Ok(Value::Object(mut object))=serde_json::from_str(text)
    && object.get("history_note").and_then(Value::as_str).map(str::trim)==Some(note.trim()){
     object.remove("history_note");
     return Some(Value::Object(object).to_string())
  }
  Some(text.clone())
 }
}
impl crate::validation::Validate for RecordedResponse {
 fn validate(&self)->Result<(),crate::validation::Invalid> {
  use crate::validation::Invalid;
  if self.run_id.len()!=32 || !self.run_id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase())
    || self.output_delivery!="not_attempted" || self.summary.version!=1
    || !matches!(self.summary.status.as_str(),"final"|"failed"|"cancelled"|"limit")
    || (self.summary.status=="final" && (self.summary.turns==0 || self.summary.texts.is_empty()
        || self.summary.error.is_some() || self.summary.effects_uncertain || self.summary.error_details.is_some())) {
   return Err(Invalid("invalid retained Run settlement"));
  }
  Ok(())
 }
}

/// Provisional public display update. Run assigns a run-wide sequence and turn
/// identity; the unchanged terminal product and exit status establish completion.
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextUpdate {
    #[serde(rename="type")]
    pub kind: super::turn::DeltaType,
    #[schemars(pattern("^[0-9a-f]{32}$"))]
    pub run_id:String,
    #[schemars(range(min=1))]
    pub turn:usize,
    #[schemars(range(min=1))]
    pub sequence:u64,
    pub timestamp_ms:i64,
    pub delta:super::turn::TextDelta,
}
impl crate::validation::Validate for TextUpdate {
    fn validate(&self)->Result<(),crate::validation::Invalid> {
        if self.run_id.len()!=32 || !self.run_id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()) || self.turn==0 || self.sequence==0 {
            return Err(crate::validation::Invalid("invalid Run text update"));
        }
        self.delta.validate()
    }
}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(untagged)]
pub enum StreamData { Delta(TextUpdate), Final(ResponseResult) }
impl crate::validation::Validate for StreamData {
    fn validate(&self)->Result<(),crate::validation::Invalid> {
        match self {Self::Delta(data)=>data.validate(),Self::Final(result)=>result.validate()}
    }
}
pub type StreamFrame = crate::component::Product<StreamData>;
pub fn stream_schema()->Value {crate::schemas::generated::<StreamFrame>()}

#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CarryForward { pub complete:bool,pub history:Vec<Entry> }
impl crate::validation::Validate for CarryForward {fn validate(&self)->Result<(),crate::validation::Invalid>{
 if !self.complete{return Err(crate::validation::Invalid("incomplete carry-forward context"));}
 for entry in &self.history {entry.validate()?;}Ok(())
}}
impl crate::validation::Validate for CredentialSelection {
 fn validate(&self)->Result<(),crate::validation::Invalid>{
  match self {
   Self::Auth{source}=>source.validate(),
   Self::Snapshot{access_token,..}=>{if access_token.is_empty()||access_token.len()>65536||access_token.contains(['\r','\n','\0']){Err(crate::validation::Invalid("invalid credential snapshot"))}else{Ok(())}}
  }
 }
}

/// A runtime change used to prepare a specific model invocation, not provider receipt.
#[derive(Debug,Clone,PartialEq,Eq,serde::Serialize,serde::Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum RuntimeChange {ReasoningEffort{previous:super::turn::Effort,effort:super::turn::Effort}}
#[derive(Debug,Clone,PartialEq,Eq,serde::Serialize,serde::Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ControlApplied {pub submission_id:crate::TraceId,pub invocation:usize,pub change:RuntimeChange}

/// Ordered activity input. The consuming component owns application semantics.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ControlMessage {pub submission_id:crate::TraceId,pub command:RuntimeControl}
pub use mrc_wire_provider::control::RuntimeControl;

#[cfg(test)]
mod live_command_tests {
 use super::*;
 use crate::validation::Validate;
 use serde_json::json;
 #[test]
 fn run_owns_live_command_validation() {
  let update:RuntimeControl=serde_json::from_value(json!({"type":"set_reasoning_effort","effort":"high"})).unwrap();
  update.validate().unwrap();
  for invalid in [json!({"type":"set_reasoning_effort","effort":"invented"}),json!({"type":"set_reasoning_effort","effort":"high","model":"other"}),json!({"type":"arbitrary_patch","path":"model"})] {
   assert!(serde_json::from_value::<RuntimeControl>(invalid).is_err());
  }
  assert!(RuntimeControl::Steering{text:" ".into()}.validate().is_err());
 }
}

/// One source for discovery and the actual attached consumer's live contract.
pub fn live_description()->super::mailbox::LiveDescription {
 super::mailbox::LiveDescription{response:Some(serde_json::json!({"x-mrc-operation-results":{
     "scratch":super::scratch::run_view_schema()
 }})),max_response_bytes:Some(super::mailbox::MAX_RESPONSE_BYTES),component:"run".into(),interface:"run".into(),version:1,schema:crate::schemas::generated::<RuntimeControl>()}
}
