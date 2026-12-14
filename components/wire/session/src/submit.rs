//! Application selections and one-shot preparation contract. No runtime code.
use serde::{Serialize,Deserialize};
use crate::validation::{Invalid,Validate};
use super::{run,context,state::identifier,invocation::{absolute,endpoint}};
pub use context::PolicyReference;
pub const MAX_REQUEST:usize=20*1024*1024;
pub const MAX_PROMPT:usize=1024*1024;
pub const MAX_METADATA:usize=16*1024*1024;
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextSelection {#[serde(default)] pub history:context::HistoryPolicy,pub endpoint:super::invocation::Endpoint,pub config:context::Config,pub policies:Vec<context::PolicyReference>}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordingSelection {
    pub state_endpoint:super::invocation::Endpoint,
    pub database_path:String,
    #[serde(default = "super::state::default_busy_timeout_ms", deserialize_with = "super::state::deserialize_busy_timeout_ms")]
    #[schemars(range(max=2147483647u32))]
    pub busy_timeout_ms: u32,
    pub timeout_seconds:u64,
}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeDefinition {
 /// Ordered references resolved by Setup on the preparation host.
 #[serde(default,skip_serializing_if="Vec::is_empty")]
 #[schemars(length(max=32))]
 pub tool_profiles:Vec<ToolProfileReference>,
 /// The runtime uses the managed Queue binding selected on its Host.
 #[serde(default,skip_serializing_if="queue_disabled")] pub queue:bool,
 #[serde(default,skip_serializing_if="empty_path")]
 pub tool_directory:std::path::PathBuf,
 /// Optional Error archive on the preparation host. Absence disables capture.
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]
 #[schemars(transform=crate::schemas::non_nullable)]
 pub error_socket:Option<std::path::PathBuf>,
 /// Operator-provided address of the same archive on a remote caller's host.
 /// No connection or forwarding is provisioned by Submit or Host.
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]
 #[schemars(transform=crate::schemas::non_nullable)]
 pub caller_error_socket:Option<std::path::PathBuf>,
 /// Explicit remote emitter locations; omitted emitters use local receiver addresses.
 #[serde(default,skip_serializing_if="std::collections::BTreeMap::is_empty")]
 pub output_locations:std::collections::BTreeMap<String,super::ssh::Connection>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub auth_directory:Option<String>,
 pub auth_endpoint:super::invocation::Endpoint,pub account:String,pub run_endpoint:super::invocation::Endpoint,
 pub execution:RuntimeExecutionConfig,pub context:Option<ContextSelection>,pub launch_cwd:Option<String>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub recording:Option<RecordingSelection>,
}
fn queue_disabled(enabled:&bool)->bool{!*enabled}
fn empty_path(path:&std::path::PathBuf)->bool {path.as_os_str().is_empty()}

/// Keep runtime order first, then append Goal pins. The same document must
/// never contribute multiple revisions to one instruction set.
pub fn merge_policies(runtime:&[context::PolicyReference],goal:&[context::PolicyReference])->Result<Vec<context::PolicyReference>,String>{
 let mut seen=std::collections::BTreeMap::new();
 let mut policies=Vec::new();
 for pin in runtime.iter().chain(goal){
  match seen.entry(pin.document_id.as_str()){
   std::collections::btree_map::Entry::Vacant(entry)=>{entry.insert(pin.revision);policies.push(pin.clone());}
   std::collections::btree_map::Entry::Occupied(entry) if *entry.get()==pin.revision=>{},
   std::collections::btree_map::Entry::Occupied(entry)=>return Err(format!("Policy {} is pinned to conflicting revisions {} and {}",pin.document_id,entry.get(),pin.revision)),
  }
 }
 Ok(policies)
}

impl RuntimeDefinition {
 /// Resolve the pins, without loading policy content. Context loads the pinned
 /// revisions at dispatch, from the source selected by the runtime.
 pub fn effective_policies(&self,goal:&[context::PolicyReference])->Result<Vec<context::PolicyReference>,String>{
  let context=self.context.as_ref();
  let runtime=context.map(|ctx|ctx.policies.as_slice()).unwrap_or_default();
  if !(runtime.is_empty() && goal.is_empty()) && context.and_then(|ctx|ctx.config.policy.as_ref()).is_none(){
   return Err("Policy pins require a Policy source in the selected runtime's Context configuration".into());
  }
  merge_policies(runtime,goal)
 }
 pub fn validate(&self)->Result<(),Invalid>{
  validate_tool_profiles(&self.tool_directory, &self.tool_profiles)?;
  if let Some(socket)=&self.error_socket {super::runtime_gate::socket(socket)?;}
  if let Some(socket)=&self.caller_error_socket {
   super::runtime_gate::socket(socket)?;
   if self.error_socket.is_none(){return Err(Invalid("caller Error address requires a selected archive"));}
  }
  if self.output_locations.len()>64{return Err(Invalid("too many output locations"));}
  for (component,connection) in &self.output_locations{crate::output::identifier(component)?;connection.validate()?;}
  if let Some(p)=&self.auth_directory{absolute(p)?;}
  endpoint(&self.auth_endpoint)?;endpoint(&self.run_endpoint)?;identifier(&self.account)?;
  if let Some(cwd)=&self.launch_cwd {absolute(cwd)?;}
  if let Some(gate)=&self.execution.gate {gate.validate()?;if !self.execution.runtime.gate_sockets.is_empty(){return Err(Invalid("explicit and provisioned Gate routes cannot be mixed"));}}
  super::run::validate_execution(&self.execution.clone().with_tools(ToolDefinition::default()))?;
  if let Some(r)=&self.recording {endpoint(&r.state_endpoint)?;absolute(&r.database_path)?;if !(1..=300).contains(&r.timeout_seconds){return Err(Invalid("invalid recording timeout"));}}
  if let Some(c)=&self.context {
   endpoint(&c.endpoint)?;
   c.config.validate()?;
   if let context::HistoryPolicy::Windowed{recent,notes}=&c.history
      && (*recent>1000 || *notes>1000 || (*recent==0 && *notes==0)) {return Err(Invalid("invalid history window sizes"));}
   for policy in &c.policies{policy.validate()?;}
   if !c.policies.is_empty()&&c.config.policy.is_none(){return Err(Invalid("policies require selected source"));}
  }
  Ok(())
 }
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeExecutionConfig {
    /// Routed components whose operations the model is deliberately not offered.
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    pub tool_less_targets:Vec<String>,
    /// Gate connectivity resolved during preparation; no remote socket names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<super::runtime_gate::Access>,
    #[serde(default, skip_serializing_if = "super::turn::OutputMode::is_single")]
    pub output_mode: super::turn::OutputMode,
    pub settings: super::turn::Settings,
    pub turn_endpoint: super::invocation::Endpoint,
    /// Complete provider Responses URL interpreted on the Turn host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_url: Option<String>,
    pub execute_endpoint: super::invocation::Endpoint,
    /// Default directory interpreted only by tools on their execution host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    #[serde(default)]
    pub runtime: super::runtime_gate::Routes,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<super::artifact::ArtifactOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_calls: Option<usize>,
    /// Full native call items, including their serialized arguments.
    #[serde(default = "run::default_tool_call_bytes")]
    #[schemars(range(min = 1))]
    pub tool_call_bytes: usize,
    /// Number of recent call IDs automatically retained with their paired results.
    #[serde(default = "run::default_tool_interaction_window")]
    #[schemars(range(min = 1))]
    pub tool_interaction_window: usize,
    #[serde(default = "run::default_tool_result_bytes")]
    pub tool_result_bytes: usize,
    #[serde(default = "run::default_continuation_window")]
    pub assistant_message_window: usize,
    #[serde(default = "run::default_continuation_window")]
    pub reasoning_summary_window: usize,
    #[serde(default = "run::default_continuation_window")]
    pub encrypted_reasoning_window: usize,
    /// Offer Run's own set_reasoning_effort tool. Manual controls remain independent.
    #[serde(default = "runtime_dynamic_reasoning")]
    pub dynamic_reasoning: bool,
    #[serde(default)]
    pub request_timeout_seconds: u64,
    #[serde(default)]
    pub tool_timeout_seconds: u64,
}

fn runtime_dynamic_reasoning()->bool {run::DEFAULT_DYNAMIC_REASONING}
impl RuntimeExecutionConfig {
    /// Prepared or provisionable routes have the same model-family contract.
    /// This does not provision Gate connectivity or invent tool families.
    pub fn tool_targets(&self)->Result<std::collections::BTreeMap<String,super::run::ToolAccess>,Invalid> {
        let names:std::collections::BTreeSet<String>=if let Some(gate)=&self.gate {
            gate.targets.iter().cloned().collect()
        }else{self.runtime.gate_sockets.keys().cloned().collect()};
        if self.tool_less_targets.iter().any(|name|!names.contains(name)){
            return Err(Invalid("A tool-less declaration must name a configured Gate target"));
        }
        Ok(names.into_iter().filter(|name|name!="goal_scratch").map(|name|{let access=if self.tool_less_targets.contains(&name){super::run::ToolAccess::ToolLess}else{super::run::ToolAccess::Required};(name,access)}).collect())
    }
 pub fn with_tools(self, tools:ToolDefinition)->run::ExecutionConfig {
  run::ExecutionConfig {
   output_mode:self.output_mode,
   settings:self.settings,
   turn_endpoint:self.turn_endpoint,
   response_url:self.response_url,
   execute_endpoint:self.execute_endpoint,
   workdir:self.workdir,
   runtime:self.runtime,
   artifact:self.artifact,
   max_turns:self.max_turns,
   max_tool_calls:self.max_tool_calls,
   tool_call_bytes:self.tool_call_bytes,
   tool_interaction_window:self.tool_interaction_window,
   tool_result_bytes:self.tool_result_bytes,
   assistant_message_window:self.assistant_message_window,
   reasoning_summary_window:self.reasoning_summary_window,
   encrypted_reasoning_window:self.encrypted_reasoning_window,
   dynamic_reasoning:self.dynamic_reasoning,
   request_timeout_seconds:self.request_timeout_seconds,
   tool_timeout_seconds:self.tool_timeout_seconds,
   tool_binaries:tools.tool_binaries,tool_config:tools.tool_config,
  }
 }
}
/// Complete resolved tool set. Empty means no tools; no implicit defaults are added.
#[derive(Clone,Default,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolDefinition {
 #[serde(default,skip_serializing_if="Option::is_none")]
 pub history_reader:Option<HistoryReader>,
 pub tool_binaries:Vec<std::path::PathBuf>,
 pub tool_config:std::collections::BTreeMap<String,serde_json::Value>,
}
#[path="submit_tool_composition.rs"]
mod tool_composition;
pub use tool_composition::{ToolComposition, ToolCompositionFailure};
#[derive(Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryReader {
 pub binary:std::path::PathBuf,pub name:String,pub database_path:String,pub scope_id:Option<String>,
 /// Declared SSH hops from Submit to the State store served by this binding.
 #[serde(default,skip_serializing_if="Vec::is_empty")] pub state_ssh:Vec<super::ssh::Connection>,
}
impl Validate for ToolDefinition {
 fn validate(&self)->Result<(),Invalid> {
  if self.tool_binaries.len()>4096 {return Err(Invalid("too many tool executables"));}
  let mut paths=std::collections::BTreeSet::new();
  for path in &self.tool_binaries {
   let path=path.to_str().ok_or(Invalid("invalid tool executable"))?;
   if path.is_empty() || path.contains('\0') || !paths.insert(path) {return Err(Invalid("invalid or duplicate tool executable"));}
  }
  if let Some(reader)=&self.history_reader {
   absolute(&reader.database_path)?;if let Some(scope)=&reader.scope_id{identifier(scope)?;}identifier(&reader.name)?;
   if reader.state_ssh.len()>2{return Err(Invalid("invalid history reader State route"));}
   for connection in &reader.state_ssh{connection.validate()?;}
   if !reader.binary.is_absolute() || !self.tool_binaries.contains(&reader.binary){return Err(Invalid("history reader executable is not selected"));}
  }
  for (path,config) in &self.tool_config {
   if !paths.contains(path.as_str()) || !config.is_object() || config.get("runtime_gate").is_some() {return Err(Invalid("invalid tool configuration"));}
  }
  Ok(())
 }
}
/// Bound the number of public Setup reads needed for one selection.
pub const MAX_TOOL_PROFILES:usize=32;
#[derive(Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolProfileReference {
 #[schemars(schema_with="runtime_reference_schema")] pub name:String,
 pub expected_revision:Option<String>,
}
/// An ordinary tool-profile definition supplied without a Setup file lookup.
/// Names share the selected referenced-profile namespace; they are not overrides.
#[derive(Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InlineToolProfile {
 #[schemars(schema_with="runtime_reference_schema")] pub name:String,
 pub definition:ToolDefinition,
}
impl Validate for InlineToolProfile {
 fn validate(&self)->Result<(),Invalid>{runtime_reference(&self.name)?;self.definition.validate()}
}
pub fn validate_inline_tool_profiles(profiles:&[InlineToolProfile])->Result<(),Invalid>{
 if profiles.len()>MAX_TOOL_PROFILES{return Err(Invalid("too many inline tool profiles"));}
 for profile in profiles{profile.validate()?;}
 // Cross-source identity conflicts are reported by Submit with both selections.
 Ok(())
}
fn validate_tool_profiles(directory:&std::path::Path, profiles:&[ToolProfileReference])->Result<(),Invalid> {
 if !directory.as_os_str().is_empty() && (!directory.is_absolute() || directory.as_os_str().as_encoded_bytes().contains(&0)) {return Err(Invalid("invalid tool profile directory"));}
 if profiles.len()>MAX_TOOL_PROFILES {return Err(Invalid("too many tool profiles"));}
 let mut names=std::collections::BTreeSet::new();
 for profile in profiles {
  runtime_reference(&profile.name)?;
  if !names.insert(&profile.name){return Err(Invalid("duplicate tool profile"));}
  if profile.expected_revision.as_ref().is_some_and(|r|r.len()!=64||!r.bytes().all(|b|b.is_ascii_hexdigit())){return Err(Invalid("invalid tool profile revision"));}
 }
 Ok(())
}

/// Only used by the explicit version-7 export/migration operation.
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LegacyRuntime {pub id:String,pub name:String,pub definition:RuntimeDefinition}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeMapping {pub id:String,#[schemars(schema_with="runtime_reference_schema")] pub runtime_ref:String,pub expected_definition:RuntimeDefinition}
/// A reference is an ASCII basename, 1..128 bytes: letter/digit first, then
/// letters, digits, '_' or '-'. The only filename is <reference>.json.
pub fn runtime_reference(s:&str)->Result<(),Invalid>{
 if s.is_empty()||s.len()>128||!s.as_bytes()[0].is_ascii_alphanumeric()||!s.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'-'){return Err(Invalid("invalid runtime file reference"));}Ok(())
}
pub(super) fn runtime_reference_schema(_: &mut schemars::SchemaGenerator)->schemars::Schema {
 serde_json::from_value(serde_json::json!({"type":"string","minLength":1,"maxLength":128,"pattern":"^[A-Za-z0-9][A-Za-z0-9_-]*$"})).unwrap()
}
impl crate::validation::Validate for RuntimeDefinition {
 fn validate(&self)->Result<(),Invalid> { RuntimeDefinition::validate(self) }
}

#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Selection {
 Scoped { scope_id:String, #[serde(default)] instructions:String, #[serde(default)] paths:Vec<crate::location::Location> },
 Goal { endpoint:super::invocation::Endpoint, config:super::goal::Config, goal:super::goal::Selector, expected_revision:Option<i64> },
 Standalone {},
}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Runtime {
 Profile { directory:std::path::PathBuf, name:Option<String>, expected_revision:Option<String> },
 Snapshot { definition:RuntimeDefinition },
}
#[derive(Default,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Overrides {
 #[serde(default,skip_serializing_if="Option::is_none")] pub terminal_attachment: Option<super::cli::TerminalAttachment>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub investigation_target:Option<String>,pub account:Option<String>,pub model:Option<String>,pub effort:Option<super::turn::Effort>,pub reasoning_summary:Option<super::turn::ReasoningSummary>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]
 #[schemars(transform=crate::schemas::non_nullable)]
 pub output_format:Option<super::turn::OutputFormat>,
}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
 #[serde(default)] pub submission: super::run::SubmissionOrigin,
 #[serde(default)] pub actor:super::state::Actor,
 pub selection:Selection,pub runtime:Runtime,pub prompt:String,
 /// Additional definitions; no profile files are read for these selections.
 #[serde(default,skip_serializing_if="Vec::is_empty")]
 #[schemars(length(max=32))]
 pub inline_tool_profiles:Vec<InlineToolProfile>,
 #[serde(default)] pub overrides:Overrides,
 #[serde(default,skip_serializing_if="Option::is_none")] pub carry_forward:Option<run::CarryForward>,
}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
 /// Client-selected Broker control socket, not runtime infrastructure.
 #[serde(default,skip_serializing_if="Option::is_none")]
 pub output_broker:Option<std::path::PathBuf>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub auth_directory:Option<String>,
 #[serde(default)] pub setup_config:super::setup::Config,
 pub setup_endpoint:super::invocation::Endpoint,
 /// Legacy caller Auth transport, ignored: destination runtime owns Auth.
 #[serde(default,skip_serializing_if="Option::is_none")]
 pub auth_endpoint:Option<super::invocation::Endpoint>,
 #[serde(default)] pub output_mode:super::turn::OutputMode,

}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(transparent)]
pub struct Request(pub crate::component::Request<Input,Config>);
impl Validate for Request {fn validate(&self)->Result<(),Invalid>{
 self.0.validate()?;
 if !matches!(self.0.operation.as_str(),"run"|"recover") {return Err(Invalid("unsupported submission"));}
 if let Some(path)=&self.0.config.output_broker{super::runtime_gate::socket(path)?;}
 self.0.config.setup_config.validate()?;
 if let Some(p)=&self.0.config.auth_directory{absolute(p)?;}
 let input=&self.0.input;
 if let Some(attachment)=&input.overrides.terminal_attachment {
  super::runtime_gate::socket(&attachment.local.socket_path)?;
  if let Some((connection,remote))=&attachment.remote {
   connection.validate()?;
   super::runtime_gate::socket(&remote.socket_path)?;
   if remote.instance_id!=attachment.local.instance_id || remote.mailbox_id!=attachment.local.mailbox_id {
    return Err(Invalid("terminal return route refers to a different attachment"));
   }
  }
 }
 validate_inline_tool_profiles(&input.inline_tool_profiles)?;
 if self.0.operation=="recover" && (input.submission.previous_trace_id.is_none() || matches!(&input.selection,Selection::Standalone{})) {return Err(Invalid("recovery requires a scope and previous trace"));}
 if (self.0.operation=="run" && input.prompt.trim().is_empty()) || input.prompt.len()>MAX_PROMPT {return Err(Invalid("invalid prompt"));}
 match &input.selection {
  Selection::Goal{endpoint:e,config,goal,expected_revision}=>{endpoint(e)?;goal.validate()?;absolute(&config.database_path)?;if expected_revision.is_some_and(|r|r<0){return Err(Invalid("invalid goal revision"));}},
  Selection::Scoped{scope_id,paths,instructions}=>{super::state::identifier(scope_id)?;crate::location::validate_locations(paths)?;if instructions.len()>MAX_PROMPT{return Err(Invalid("instructions exceed bounds"));}},
  Selection::Standalone{}=>{},
 }
 match &input.runtime {
  Runtime::Profile{directory,name,expected_revision}=>{if !directory.as_os_str().is_empty() && !directory.is_absolute(){return Err(Invalid("invalid profile directory"));}if let Some(n)=name{runtime_reference(n)?;}if expected_revision.as_ref().is_some_and(|r|r.len()!=64){return Err(Invalid("invalid profile revision"));}},
  Runtime::Snapshot{definition}=>definition.validate()?,
 }

 for value in [&input.overrides.account,&input.overrides.model].into_iter().flatten(){identifier(value)?;}
 if let Some(carry)=&input.carry_forward{carry.validate()?;}
 endpoint(&self.0.config.setup_endpoint)?;
 if let Some(e)=&self.0.config.auth_endpoint{endpoint(e)?;}
 
 Ok(())
}}
pub fn request_schema()->serde_json::Value {
 let mut variants=Vec::new();
 for operation in ["run","recover"] {
  let mut request=crate::schemas::generated::<Request>();
  request["properties"]["operation"]=serde_json::json!({"const":operation});
  variants.push(request);
 }
 serde_json::json!({"oneOf":variants})
}
pub fn response_schema()->serde_json::Value {
 let mut result=run::stream_schema();
 let product=result["properties"]["result"].clone();
 result["x-mrc-operation-results"]=serde_json::json!({"run":product,"recover":product});
 result
}

/// Metadata published on `preparation.completed` before ownership transfers.
/// The prepared next number is a proposed interaction ordinal, not confirmed admission.
/// It is forwarded to Run; only `interaction.admitted` announces the interaction.
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
pub struct PreparationCompleted {
 pub operation: String,
 #[serde(default, skip_serializing_if="Option::is_none")]
 pub turn_number: Option<u64>,
}

/// Effective execution selection after resolution and overrides. Raw owner facts;
/// consumers choose their own relevance, units, and presentation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolvedSelection {
 pub runtime: ResolvedRuntime,
 pub workdir: Option<String>,
 pub max_model_invocations: Option<usize>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="source",rename_all="snake_case",deny_unknown_fields)]
pub enum ResolvedRuntime {
 Profile {name:String,revision:String},
 Snapshot {},
}

#[cfg(test)]
mod resolved_selection_tests {
 use super::*;
 #[test]
 fn provenance_is_explicit_and_roundtrips_without_presentation_fields() {
  for runtime in [ResolvedRuntime::Snapshot{},ResolvedRuntime::Profile{name:"custom".into(),revision:"a".repeat(64)}] {
   let fact=ResolvedSelection{runtime,workdir:Some("/remote/work".into()),max_model_invocations:Some(64)};
   let value=serde_json::to_value(&fact).unwrap();
   assert_eq!(serde_json::from_value::<ResolvedSelection>(value.clone()).unwrap(),fact);
   assert_eq!(value.as_object().unwrap().len(),3);
   let mut invalid=value;invalid["display"]=serde_json::json!("Runtime custom");
   assert!(serde_json::from_value::<ResolvedSelection>(invalid).is_err());
  }
 }
}
