//! Model-facing Goal definition and path operations. Goal alone owns index behavior and storage.
use serde::Deserialize;
use schemars::JsonSchema;
use serde_json::{Value,json};
use crate::validation::{Invalid,Validate};
use super::goal::{Selector,PathDefinition,Location};
pub const COMPONENT:&str="mrc-tool-goal";
pub const MAX_REQUEST:usize=1_048_576;
pub const MAX_RESPONSE:usize=16_777_216;
pub const CLEANUP_SECONDS:u64=2;
pub const DELIVERY_SECONDS:u64=5;
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty{}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalInput {
 /// Explicit goal, or omit only when trusted configuration binds a current goal.
 pub goal:Option<Selector>,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateInput {pub definition:super::goal::GoalDefinition}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DefinitionUpdateInput {
 pub goal:Option<Selector>,
 /// Complete replacement definition; omitted optional settings are cleared.
 pub definition:super::goal::GoalDefinition,
 #[schemars(range(min=0))] pub expected_revision:i64,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourcesInput {pub goal:super::goal::Selector,#[schemars(range(min=0))] pub expected_revision:i64,pub resources:super::goal::Resources}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandSetInput {
 pub goal:Option<Selector>, #[schemars(range(min=0))] pub expected_revision:i64,
 pub command:super::goal::ShellCommand,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandRemoveInput {
 pub goal:Option<Selector>, #[schemars(range(min=0))] pub expected_revision:i64, pub name:String,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandsInput {pub goal:Option<Selector>,pub expected_revision:i64,pub commands:Vec<super::goal::ShellCommand>}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActiveInput {
 pub goal:Option<Selector>,pub active:bool,#[schemars(range(min=0))] pub expected_revision:i64,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListInput {
 #[serde(default)] pub status:super::goal::StatusFilter,
 pub location:Option<Location>, pub after_id:Option<String>,
 #[serde(default="list_limit")] #[schemars(range(min=1,max=100))] pub limit:usize,
}
fn list_limit()->usize{100}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntryInput {pub goal:Option<Selector>,pub path_id:String}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddInput {pub goal:Option<Selector>,pub definition:PathDefinition}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateInput {pub goal:Option<Selector>,pub path_id:String,pub definition:PathDefinition}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalConfig {
 /// Database path on the Gate/Goal machine, not necessarily the tool machine.
 pub database_path:String,
 pub current_goal:Option<Selector>,
 /// Optional caller execution budget; omission/null means no duration limit.
 #[serde(default)] #[schemars(range(min=1))] pub timeout_seconds:Option<u64>,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub runtime_gate:super::runtime_gate::Binding,pub goal:GoalConfig}
pub use crate::tools::storage::AbsolutePath;

pub struct Request {pub trace_id:crate::TraceId,pub request_id:Option<String>,pub operation:Operation,pub output_targets:Vec<crate::output::Target>,pub result_delivery:crate::output::ResultDelivery}
pub enum Operation {Describe,Goal(super::goal::Operation,Config)}
impl Operation {
 pub fn schema_definitions()->Vec<(&'static str,Value,Value,&'static str)>{
  let config=crate::schemas::generated::<Config>();
  vec![
   ("describe_tools",crate::schemas::generated::<Empty>(),crate::schemas::generated::<Empty>(),"Describe tools without storage effects."),
   ("goal_create",crate::schemas::generated::<CreateInput>(),config.clone(),"Create a Goal from a complete definition. Use locations for discovery. To set the default tool directory, use goal_path_add with definition.working_directory=true. Creation does not select or attach the Goal, create directories or resolve profiles. Do not automatically retry an uncertain mutation."),
   ("goal_update",crate::schemas::generated::<DefinitionUpdateInput>(),config.clone(),"Replace a Goal definition using its expected revision. Read with goal_get first; omitted optional settings are cleared. Preserves Goal identity, resources, active state and path index. Does not modify an ongoing interaction or resolve profiles. Do not automatically retry an uncertain mutation."),
   ("goal_list",crate::schemas::generated::<ListInput>(),config.clone(),"List Goal identities, revisions, scopes, session and runtime selections. Use goal_get for complete definitions. One bounded page, active by default; status selects inactive or all, with optional location filtering. Continue with the returned next_after_id. Location host must use the stored host identity; do not substitute local for a known host label. Prefer goal_get with a known ID instead of rediscovering by location. Does not select a Goal."),
   ("goal_command_set",crate::schemas::generated::<CommandSetInput>(),config.clone(),"Create or replace one named Goal shell command. Read goal_get for the revision. Supply the complete command entry with name, purpose, literal command and optional key. Omit key to clear its binding. Other commands keep their bindings and order. Saving does not execute it."),
   ("goal_command_remove",crate::schemas::generated::<CommandRemoveInput>(),config.clone(),"Remove one named Goal shell command and its key binding. Use the exact name and current revision from goal_get."),
   ("goal_commands_set",crate::schemas::generated::<CommandsInput>(),config.clone(),"Save the complete list of named Goal shell commands. Use goal_get first, retain other commands, and pass the current revision. Set key to a chord such as ctrl+1. Saving never executes a command."),
   ("goal_active_set",crate::schemas::generated::<ActiveInput>(),config.clone(),"Deactivate or reactivate a Goal with expected revision. Preserves all data and existing Runs; inactive Goals are hidden from ordinary selection and reject new submissions."),
   ("goal_resources_set",crate::schemas::generated::<ResourcesInput>(),config.clone(),"Replace Goal-owned resource associations with an expected revision. Does not query resource existence or liveness, create resources, or cascade deletion. Session replacement is allowed; no retry after uncertain mutation."),
   ("goal_get",crate::schemas::generated::<GoalInput>(),config.clone(),"Read a Goal definition, its saved commands and key bindings, and its revision. Pass goal:{id:...} (preferred) or goal:{name:...}; omit only when trusted configuration explicitly binds a current Goal. A Goal mentioned in conversation or a working directory does not establish that binding. If selection is rejected, supply the known explicit selector rather than repeating an empty call. Does not attach, switch, or modify it."),
   ("goal_path_list",crate::schemas::generated::<GoalInput>(),config.clone(),"List a goal's descriptive path index, including its working-directory marker. No filesystem discovery or remote connection."),
   ("goal_path_get",crate::schemas::generated::<EntryInput>(),config.clone(),"Read one goal path by stable entry ID."),
   ("goal_path_add",crate::schemas::generated::<AddInput>(),config.clone(),"Register a local absolute or SSH path with optional description and working-directory marker. Only an absolute executor-local filesystem path can be the working directory. Does not create directories or select executors."),
   ("goal_path_update",crate::schemas::generated::<UpdateInput>(),config.clone(),"Replace path metadata while preserving entry ID. Setting working_directory clears the previous marker and changes the default for subsequent submissions; SSH locations cannot be marked."),
   ("goal_path_remove",crate::schemas::generated::<EntryInput>(),config,"Remove a path from the index, not from the filesystem. Removing the working directory leaves subsequent submissions defaulting to /."),
  ]
 }
}
fn selected(goal:Option<Selector>,cfg:&Config)->Result<Selector,Invalid>{
 goal.or_else(||cfg.goal.current_goal.clone()).ok_or(Invalid("explicit goal or trusted current goal required"))
}
impl Request {
 pub fn parse(raw:Value)->Result<Self,Invalid>{
  let e:crate::tools::Request=serde_json::from_value(raw).map_err(|_|Invalid("invalid Goal tool envelope"))?;e.validate()?;
  let operation=if e.operation=="describe_tools" {
   serde_json::from_value::<Empty>(e.input).map_err(|_|Invalid("invalid discovery"))?;
   serde_json::from_value::<Empty>(e.config).map_err(|_|Invalid("invalid discovery"))?;
   Operation::Describe
  }else{
   let cfg:Config=serde_json::from_value(e.config).map_err(|_|Invalid("invalid Goal tool config"))?;
   cfg.runtime_gate.validate()?;super::invocation::absolute(&cfg.goal.database_path)?;
   if let Some(goal)=&cfg.goal.current_goal{goal.validate()?;}
   super::runtime_gate::validate_timeout(cfg.goal.timeout_seconds)?;
   use super::goal::Operation as G;
   let op=match e.operation.as_str(){
    "goal_create"=>{let i:CreateInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal create input"))?;G::GoalCreate{definition:i.definition}},
    "goal_update"=>{let i:DefinitionUpdateInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal update input"))?;G::GoalUpdate{goal:selected(i.goal,&cfg)?,definition:i.definition,expected_revision:Some(i.expected_revision)}},
    "goal_list"=>{let i:ListInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal list input"))?;if i.limit>100{return Err(Invalid("Goal tool page limit is 100"));}G::GoalList{status:i.status,location:i.location,after_id:i.after_id,limit:i.limit}},
    "goal_command_set"=>{
     let i:CommandSetInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal command set input"))?;
     G::GoalCommandSet{goal:selected(i.goal,&cfg)?,expected_revision:i.expected_revision,command:i.command}
    },
    "goal_command_remove"=>{
     let i:CommandRemoveInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal command remove input"))?;
     G::GoalCommandRemove{goal:selected(i.goal,&cfg)?,expected_revision:i.expected_revision,name:i.name}
    },
    "goal_commands_set"=>{let i:CommandsInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal commands input"))?;G::GoalCommandsSet{goal:selected(i.goal,&cfg)?,expected_revision:i.expected_revision,commands:i.commands}},
    "goal_active_set"=>{let i:ActiveInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal active input"))?;G::GoalActiveSet{goal:selected(i.goal,&cfg)?,active:i.active,expected_revision:i.expected_revision}},
    "goal_resources_set"=>{let i:ResourcesInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal resources input"))?;G::GoalResourcesSet{goal:i.goal,expected_revision:i.expected_revision,resources:i.resources}},
    "goal_get"=>{let i:GoalInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal get input"))?;G::GoalGet{goal:selected(i.goal,&cfg)?}},
    "goal_path_list"=>{let i:GoalInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid path list input"))?;G::GoalPathList{goal:selected(i.goal,&cfg)?}},
    "goal_path_get"|"goal_path_remove"=>{
     let i:EntryInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid path entry input"))?;
     let goal=selected(i.goal,&cfg)?;
     if e.operation=="goal_path_get"{G::GoalPathGet{goal,path_id:i.path_id}}else{G::GoalPathRemove{goal,path_id:i.path_id}}
    },
    "goal_path_add"=>{let i:AddInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid path add input"))?;G::GoalPathAdd{goal:selected(i.goal,&cfg)?,definition:i.definition}},
    "goal_path_update"=>{let i:UpdateInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid path update input"))?;G::GoalPathUpdate{goal:selected(i.goal,&cfg)?,path_id:i.path_id,definition:i.definition}},
    _=>return Err(Invalid("unknown Goal tool operation")),
   };
   op.validate()?;Operation::Goal(op,cfg)
  };
  Ok(Self{trace_id:e.trace_id,request_id:e.request_id,operation,output_targets:e.output_targets,result_delivery:e.result_delivery})
 }
}
pub fn request_schema()->Value{json!({"oneOf":Operation::schema_definitions().into_iter().map(|(op,input,config,_)|{
 let mut s=crate::schemas::request();s["properties"]["operation"]=json!({"const":op});s["properties"]["input"]=input;s["properties"]["config"]=config;s
}).collect::<Vec<_>>()})}
pub use crate::tools::storage::RejectedResult;
#[derive(serde::Serialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Navigation {
 pub id:String, pub name:String, pub active:bool, pub revision:i64,
 pub scope_id:String, pub runtime_ref:String,
 #[serde(skip_serializing_if="Option::is_none")] pub session_id:Option<String>,
}
#[derive(serde::Serialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandReceipt {
 pub goal_id:String, pub revision:i64, pub command_count:usize,
 #[serde(skip_serializing_if="Option::is_none")] pub saved:Option<String>,
 #[serde(skip_serializing_if="Option::is_none")] pub removed:Option<String>,
}
pub fn response_schema()->Value{
 let mut schema=super::goal::response_schema();
 schema["x-mrc-operation-results"]["goal_list"]=crate::schemas::generated::<super::state::Page<Navigation>>();
 for name in ["goal_command_set","goal_command_remove","goal_commands_set"] {
  schema["x-mrc-operation-results"][name]=crate::schemas::generated::<CommandReceipt>();
 }
 schema["x-mrc-operation-rejection"]=crate::schemas::generated::<RejectedResult>();
 schema["x-mrc-operation-results"].as_object_mut().expect("Goal results").retain(|op,_|op.starts_with("goal_path_")||op=="goal_list"||op=="goal_get"||op=="goal_resources_set"||op=="goal_command_set"||op=="goal_command_remove"||op=="goal_commands_set"||op=="goal_active_set"||op=="goal_create"||op=="goal_update");
 schema
}
