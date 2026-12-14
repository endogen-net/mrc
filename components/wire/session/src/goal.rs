//! Goal definitions and executable contract. No runtime, history or queue ownership.
use serde::{Serialize,Deserialize};
use crate::validation::{Invalid,Validate};
use super::{state::{identifier,page},invocation::absolute,submit::{runtime_reference,runtime_reference_schema}};
pub const COMPONENT:&str="mrc-goal";
pub const PROTOCOL:&str="mrc-component";
pub const DESCRIPTION:&str="Revisioned goal definitions, runtime references and opaque scope associations.";
pub const MAX_REQUEST:usize=16*1024*1024;
pub const MAX_RESPONSE:usize=16*1024*1024;

#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(untagged,deny_unknown_fields)]
pub enum Selector { Id {id:String}, Name {name:String} }
impl Selector {pub fn validate(&self)->Result<(),Invalid>{match self {Self::Id{id}=>identifier(id),Self::Name{name}=>identifier(name)}}}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Location {pub host:String,pub path:String}
impl Location {pub fn validate(&self)->Result<(),Invalid>{identifier(&self.host)?;absolute(&self.path)}}
/// Descriptive location metadata. No filesystem lookup, SSH connection or routing.
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathDefinition {
 /// Absolute local path, host:/absolute/path, or ssh://host/absolute/path. At most 4096 UTF-8 bytes.
 pub path:String,
 /// Optional description of the location; at most 4096 UTF-8 bytes.
 #[serde(default,skip_serializing_if="Option::is_none")] pub description:Option<String>,
 /// Default working directory on the executor; requires an absolute filesystem path.
 pub working_directory:bool,
}
impl PathDefinition {
 pub fn validate(&self)->Result<(),Invalid>{
  if self.path.len()>4096 || self.path.chars().any(char::is_control) {return Err(Invalid("invalid goal path"));}
  if self.working_directory { absolute(&self.path)?; }
  if !self.path.starts_with('/') {
   let host=if let Some(uri)=self.path.strip_prefix("ssh://") {
    uri.split_once('/').ok_or(Invalid("SSH location requires a host and absolute path"))?.0
   }else{
    if self.path.contains("://"){return Err(Invalid("unsupported goal path scheme"));}
    self.path.split_once(":/").ok_or(Invalid("expected absolute local path or SSH location"))?.0
   };
   if host.is_empty() || host.starts_with('-') || host.chars().any(|c|c.is_whitespace()||matches!(c,'/'|'?'|'#')) {
    return Err(Invalid("invalid SSH location"));
   }
  }
  if self.description.as_ref().is_some_and(|d|d.len()>4096){return Err(Invalid("goal path description exceeds bounds"));}
  Ok(())
 }
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalPath {pub id:String,#[serde(flatten)] pub definition:PathDefinition}
impl GoalPath {pub fn validate(&self)->Result<(),Invalid>{identifier(&self.id)?;self.definition.validate()}}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathResult {pub goal_id:String,pub entry:GoalPath}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathsResult {pub goal_id:String,pub entries:Vec<GoalPath>}
pub const MAX_PATHS:usize=64;

#[derive(Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
/// Goal owns canonical internal-name semantics on writes. Legacy names remain readable
/// for explicit migration; names and selectors retain the bounded string contract.
pub struct GoalDefinition {
 pub name:String,
 /// Goal instructions: free-form multiline guidance; may be empty.
 pub instructions:String,
 pub locations:Vec<Location>,pub scope_id:String,#[schemars(schema_with="runtime_reference_schema")] pub runtime_ref:String,
 /// Additional ordinary tool profiles, resolved with runtime profiles at dispatch.
 #[serde(default,skip_serializing_if="Vec::is_empty")]
 #[schemars(length(max=32))]
 pub inline_tool_profiles:Vec<super::submit::InlineToolProfile>,
 /// Additional pinned policy documents, loaded using the runtime's Policy source.
 #[serde(default,skip_serializing_if="Vec::is_empty")]
 #[schemars(length(max=32))]
 pub policies:Vec<super::context::PolicyReference>,
 /// Goal-selected model; clients requiring a model reject omission.
 #[serde(default,skip_serializing_if="Option::is_none")] pub model:Option<String>,
 /// Goal-selected reasoning effort using Turn's public vocabulary.
 #[serde(default,skip_serializing_if="Option::is_none")] pub reasoning_effort:Option<super::turn::Effort>,
 /// Explicit goal account; omission uses Auth's configured default.
 #[serde(default,skip_serializing_if="Option::is_none")] pub account:Option<String>}

impl GoalDefinition {pub fn validate(&self)->Result<(),Invalid>{identifier(&self.name)?;identifier(&self.scope_id)?;runtime_reference(&self.runtime_ref)?;super::submit::validate_inline_tool_profiles(&self.inline_tool_profiles)?;if self.policies.len()>32{return Err(Invalid("too many Goal policies"));}for policy in &self.policies{policy.validate()?;}super::submit::merge_policies(&[],&self.policies).map_err(|_|Invalid("conflicting revisions in Goal policies"))?;if let Some(account)=&self.account{identifier(account)?;}if self.model.as_ref().is_some_and(|model|model.is_empty()){return Err(Invalid("model must be nonempty"));}if self.instructions.len()>65536||self.locations.len()>64{return Err(Invalid("goal definition exceeds bounds"));}for l in &self.locations{l.validate()?;}Ok(())}}
/// A shell command stored with a Goal and invoked explicitly by an operator.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShellCommand {
 pub name:String,
 pub purpose:String,
 pub command:String,
 /// Optional client shortcut, e.g. ctrl+1, f7, or CLI command-mode esc+1 (Esc, then 1).
 #[serde(default,skip_serializing_if="Option::is_none")]
 pub key:Option<String>,
}
fn validate_command_name(name: &str) -> Result<(), Invalid> {
 if name.is_empty() || name.len()>64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b'_'|b'-')) {
  return Err(Invalid("invalid command name"));
 }
 Ok(())
}

pub fn validate_commands(commands:&[ShellCommand])->Result<(),Invalid>{
 if commands.len()>64{return Err(Invalid("too many Goal commands"));}
 let mut names=std::collections::HashSet::new();
 let mut keys=std::collections::HashSet::new();
 for c in commands {
  validate_command_name(&c.name)?;
  if !names.insert(&c.name){return Err(Invalid("invalid or duplicate command name"));}
  if c.purpose.trim().is_empty() || c.purpose.len()>512 || c.purpose.chars().any(char::is_control) || c.command.trim().is_empty() || c.command.len()>16384 || c.command.contains(char::from(0)){return Err(Invalid("invalid Goal command"));}
  if let Some(key)=&c.key {
   if key.is_empty() || key.len()>40 || !key.is_ascii() || key.chars().any(|c|c.is_whitespace()||c.is_control()) || !keys.insert(key.to_ascii_lowercase()){return Err(Invalid("invalid or duplicate command key"));}
  }
 }
 Ok(())
}
/// Goal-owned opaque associations, not resource existence, status or lifetime.
#[derive(Debug,Clone,Default,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Resources {
 /// Default submission collection; its name may be absent.
 pub queue_id:Option<String>,
 /// Additional collection references, not copied metadata or resource ownership.
 #[serde(default,skip_serializing_if="Vec::is_empty")]
 pub queue_ids:Vec<String>,
 pub session_id:Option<String>,
 pub cron_ids:Vec<crate::TraceId>,
}
impl Resources {
 pub fn validate(&self)->Result<(),Invalid>{
  if let Some(id)=&self.queue_id{identifier(id)?;}
  if self.queue_ids.len()>63{return Err(Invalid("too many Queue associations"));}
  for (i,id) in self.queue_ids.iter().enumerate(){identifier(id)?;if self.queue_id.as_ref()==Some(id)||self.queue_ids[..i].contains(id){return Err(Invalid("duplicate Queue association"));}}
  if let Some(id)=&self.session_id{identifier(id)?;}
  Ok(())
 }
}
#[derive(Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Goal {#[serde(default,skip_serializing_if="Vec::is_empty")] pub commands:Vec<ShellCommand>,#[serde(default="active_default")] pub active:bool,pub id:String,#[schemars(range(min=0))] pub revision:i64,#[serde(default)] pub resources:Resources,#[serde(flatten)] pub definition:GoalDefinition}

pub fn active_default()->bool{true}
#[derive(Clone,Copy,Default,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum StatusFilter {#[default] Active,Inactive,All}
impl StatusFilter {pub fn active(self)->Option<bool>{match self{Self::Active=>Some(true),Self::Inactive=>Some(false),Self::All=>None}}}
#[derive(Clone,Default,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub database_path:String}
impl crate::validation::Validate for Config {fn validate(&self)->Result<(),Invalid>{absolute(&self.database_path)}}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="op",rename_all="snake_case",deny_unknown_fields)]
pub enum Operation {
 /// Replace the selected Goal's named shell commands using its current revision.
 GoalCommandsSet {goal:Selector,expected_revision:i64,commands:Vec<ShellCommand>},
 /// Create or replace one named command in its existing position, appending new names.
 GoalCommandSet {goal:Selector, #[schemars(range(min=0))] expected_revision:i64, command:ShellCommand},
 /// Remove one command and its binding by exact name.
 GoalCommandRemove {goal:Selector, #[schemars(range(min=0))] expected_revision:i64, name:String},
 /// Initialize the selected Goal store; create-only rejects an existing store.
 DatabaseInit {#[serde(default)] create_only:bool},
 /// Create a Goal from its complete definition.
 GoalCreate {definition:GoalDefinition},
 /// Replace a Goal definition, optionally guarding its current revision.
 GoalUpdate {goal:Selector,definition:GoalDefinition,#[serde(default,skip_serializing_if="Option::is_none")] #[schemars(range(min=0))] expected_revision:Option<i64>},
 /// Read one Goal by its explicit selector.
 GoalGet {goal:Selector},
 /// Change a Goal's active state with a revision guard.
 GoalActiveSet {goal:Selector,active:bool,#[schemars(range(min=0))] expected_revision:i64},
 /// Replace opaque associations without querying or creating resources.
 GoalResourcesSet {goal:Selector,#[schemars(range(min=0))] expected_revision:i64,resources:Resources},
 /// List the selected Goal's descriptive paths.
 GoalPathList {goal:Selector},
 /// Read a descriptive path by its stable entry identity.
 GoalPathGet {goal:Selector,path_id:String},
 /// Add descriptive path metadata without creating filesystem resources.
 GoalPathAdd {goal:Selector,definition:PathDefinition},
 /// Replace metadata, preserving entry identity. No expected-revision guard.
 GoalPathUpdate {goal:Selector,path_id:String,definition:PathDefinition},
 /// Remove descriptive path metadata, not its filesystem target.
 GoalPathRemove {goal:Selector,path_id:String},
 /// Delete one Goal without deleting its associated component resources.
 GoalDelete {goal:Selector},
 /// Delete whole goals associated with the exact local directory, including other associations.
 GoalDeleteDirectory {path:String},
 /// Read the default Goal selection.
 DefaultGet {},
 /// Save or explicitly clear the default Goal selection.
 #[schemars(transform = required_default)]
 DefaultSet {#[serde(deserialize_with="required_nullable")] goal:Option<Selector>},
 /// List Goals associated with an exact local directory, with bounded paging.
 GoalListDirectory {#[serde(default)] status:StatusFilter,path:String,after_id:Option<String>,limit:usize},
 /// List Goals using explicit status, location and paging filters.
 GoalList {#[serde(default)] status:StatusFilter,location:Option<Location>,after_id:Option<String>,limit:usize},
 /// Explicit import; conflicts reject the whole page without changing existing goals.
 GoalImport {goals:Vec<Goal>},
}
impl Operation {
 pub fn validate(&self)->Result<(),Invalid>{match self {
  Self::DatabaseInit{..}|Self::DefaultGet{}=>{},
  Self::DefaultSet{goal}=>{if let Some(goal)=goal{goal.validate()?;}},
  Self::GoalActiveSet{goal,expected_revision,..}=>{goal.validate()?;if *expected_revision<0{return Err(Invalid("invalid expected revision"));}},
  Self::GoalCommandsSet{goal,expected_revision,commands}=>{goal.validate()?;validate_commands(commands)?;if *expected_revision<0{return Err(Invalid("invalid expected revision"));}},
  Self::GoalCommandSet{goal,expected_revision,command}=>{
   goal.validate()?; validate_commands(std::slice::from_ref(command))?;
   if *expected_revision<0{return Err(Invalid("invalid expected revision"));}
  },
  Self::GoalCommandRemove{goal,expected_revision,name}=>{
   goal.validate()?; validate_command_name(name)?;
   if *expected_revision<0{return Err(Invalid("invalid expected revision"));}
  },
  Self::GoalResourcesSet{goal,expected_revision,resources}=>{goal.validate()?;resources.validate()?;if *expected_revision<0{return Err(Invalid("invalid expected revision"));}},
  Self::GoalCreate{definition}=>definition.validate()?,
  Self::GoalUpdate{goal,definition,expected_revision}=>{goal.validate()?;definition.validate()?;if expected_revision.is_some_and(|r|r<0){return Err(Invalid("invalid expected revision"));}},
  Self::GoalGet{goal}|Self::GoalDelete{goal}|Self::GoalPathList{goal}=>goal.validate()?,
  Self::GoalPathGet{goal,path_id}|Self::GoalPathRemove{goal,path_id}=>{goal.validate()?;identifier(path_id)?;},
  Self::GoalPathAdd{goal,definition}=>{goal.validate()?;definition.validate()?;},
  Self::GoalPathUpdate{goal,path_id,definition}=>{goal.validate()?;identifier(path_id)?;definition.validate()?;},
  Self::GoalDeleteDirectory{path}=>absolute(path)?,
  Self::GoalListDirectory{path,after_id,limit,..}=>{absolute(path)?;if let Some(id)=after_id{identifier(id)?;}page(*limit)?;},
  Self::GoalList{location,after_id,limit,..}=>{if let Some(l)=location{l.validate()?;}if let Some(id)=after_id{identifier(id)?;}page(*limit)?;},
  Self::GoalImport{goals}=>{page(goals.len())?;for goal in goals{goal.validate()?;}},
 }Ok(())}
}
impl Goal {pub fn validate(&self)->Result<(),Invalid>{validate_commands(&self.commands)?;identifier(&self.id)?;self.definition.validate()?;self.resources.validate()?;if self.revision<0{return Err(Invalid("invalid goal revision"));}Ok(())}}
pub struct Request {pub trace_id:crate::TraceId,pub database_path:String,pub operation:Operation,pub output_targets:Vec<crate::output::Target>,pub result_delivery:crate::output::ResultDelivery}
impl Request {
 pub fn parse(raw:serde_json::Value)->Result<Self,Invalid>{
  use crate::validation::Validate;
  crate::correlation::required_trace(&raw)?;
  for field in ["request_id","output_targets","result_delivery"]{if raw.get(field).is_some_and(serde_json::Value::is_null){return Err(Invalid("optional outer fields cannot be null"));}}
  let envelope:crate::component::Request<serde_json::Map<String,serde_json::Value>,Config>=serde_json::from_value(raw).map_err(|_|Invalid("invalid request shape"))?;
  envelope.validate()?;
  envelope.config.validate()?;
  let mut input=envelope.input;
  if input.contains_key("op"){return Err(Invalid("input must not contain op"));}
  input.insert("op".into(),envelope.operation.into());
  let operation:Operation=serde_json::from_value(input.into()).map_err(|_|Invalid("invalid operation input"))?;
  operation.validate()?;
  Ok(Self{trace_id:envelope.trace_id,database_path:envelope.config.database_path,operation,output_targets:envelope.output_targets, result_delivery:envelope.result_delivery})
 }
}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalResult {pub goal:Goal}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_default)]
pub struct DefaultResult { #[serde(deserialize_with="required_nullable")] pub goal:Option<Goal> }
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportResult {pub imported:usize}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteResult {pub deleted:usize}
pub fn request_schema()->serde_json::Value{crate::schemas::operation_requests::<Operation,Config>()}
pub fn response_schema()->serde_json::Value{
 let mut schema=crate::schemas::product();
 schema["x-mrc-operation-results"]=serde_json::json!({
 "goal_command_set":crate::schemas::generated::<GoalResult>(),
 "goal_command_remove":crate::schemas::generated::<GoalResult>(),
 "goal_commands_set":crate::schemas::generated::<GoalResult>(),
 "goal_resources_set":crate::schemas::generated::<GoalResult>(),
 "default_get":crate::schemas::generated::<DefaultResult>(),"default_set":crate::schemas::generated::<DefaultResult>(),
 "goal_active_set":crate::schemas::generated::<GoalResult>(),"goal_create":crate::schemas::generated::<GoalResult>(),"goal_update":crate::schemas::generated::<GoalResult>(),"goal_get":crate::schemas::generated::<GoalResult>(),
 "goal_delete":crate::schemas::generated::<DeleteResult>(),"goal_delete_directory":crate::schemas::generated::<DeleteResult>(),
 "goal_list_directory":crate::schemas::generated::<super::state::Page<Goal>>(),
 "goal_list":crate::schemas::generated::<super::state::Page<Goal>>(),"goal_import":crate::schemas::generated::<ImportResult>(),
 "goal_path_list":crate::schemas::generated::<PathsResult>(),
 "goal_path_get":crate::schemas::generated::<PathResult>(),"goal_path_add":crate::schemas::generated::<PathResult>(),
 "goal_path_update":crate::schemas::generated::<PathResult>(),"goal_path_remove":crate::schemas::generated::<DeleteResult>(),
 "database_init":crate::schemas::generated::<super::state::DatabaseResult>()});schema
}

/// Validate products at executable dependency boundaries using the same Wire types.
pub fn validate_result(operation:&Operation,value:&serde_json::Value)->Result<(),Invalid>{
 match operation{
  Operation::GoalPathList{..}=>{
   let result:PathsResult=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid goal paths result"))?;
   identifier(&result.goal_id)?;
   validate_paths(&result.entries)?;
  },
  Operation::GoalPathGet{..}|Operation::GoalPathAdd{..}|Operation::GoalPathUpdate{..}=>{
   let result:PathResult=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid goal path result"))?;
   identifier(&result.goal_id)?;result.entry.validate()?;
   if let Operation::GoalPathGet{path_id,..}|Operation::GoalPathUpdate{path_id,..}=operation {
    if path_id!=&result.entry.id{return Err(Invalid("goal path identity mismatch"));}
   }
  },
  Operation::GoalPathRemove{..}=>{
   let result:DeleteResult=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid goal path deletion"))?;
   if result.deleted!=1{return Err(Invalid("incomplete goal path deletion"));}
  },
  Operation::DefaultGet{}|Operation::DefaultSet{..}=>{let result:DefaultResult=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid default goal result"))?;if let Some(goal)=result.goal{goal.validate()?;}},
  Operation::GoalCommandSet{..}|Operation::GoalCommandRemove{..}|Operation::GoalCommandsSet{..}|Operation::GoalResourcesSet{..}|Operation::GoalActiveSet{..}|Operation::GoalCreate{..}|Operation::GoalUpdate{..}|Operation::GoalGet{..}=>{
   let result:GoalResult=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid goal result"))?;result.goal.validate()?;
   let mutation = match operation {
    Operation::GoalCommandsSet{goal,expected_revision,commands} =>
     Some((goal,expected_revision,commands==&result.goal.commands)),
    Operation::GoalCommandSet{goal,expected_revision,command} =>
     Some((goal,expected_revision,result.goal.commands.contains(command))),
    Operation::GoalCommandRemove{goal,expected_revision,name} =>
     Some((goal,expected_revision,result.goal.commands.iter().all(|c| &c.name!=name))),
    _ => None,
   };
   if let Some((goal,revision,commands_match))=mutation {
    let identity=match goal{Selector::Id{id}=>id==&result.goal.id,Selector::Name{name}=>name==&result.goal.definition.name};
    if !identity || revision.checked_add(1)!=Some(result.goal.revision) || !commands_match {return Err(Invalid("Goal commands receipt mismatch"));}
   }
   if let Operation::GoalResourcesSet{resources,expected_revision,goal}=operation{
    let identity_matches=match goal{Selector::Id{id}=>id==&result.goal.id,Selector::Name{name}=>name==&result.goal.definition.name};
    if !identity_matches || result.goal.resources!=*resources || expected_revision.checked_add(1)!=Some(result.goal.revision){return Err(Invalid("goal resources receipt mismatch"));}
   }
   if let Operation::GoalActiveSet{active,expected_revision,..}=operation{
    if result.goal.active!=*active || expected_revision.checked_add(1)!=Some(result.goal.revision){return Err(Invalid("goal status receipt mismatch"));}
   }
  },
  Operation::GoalList{limit,..}|Operation::GoalListDirectory{limit,..}=>{
   let result:super::state::Page<Goal>=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid goal page"))?;
   if result.entries.len()>*limit{return Err(Invalid("goal page exceeds selected limit"));}
   let status=match operation{Operation::GoalList{status,..}|Operation::GoalListDirectory{status,..}=>*status,_=>unreachable!()};
   for goal in &result.entries{goal.validate()?;if status.active().is_some_and(|active|active!=goal.active){return Err(Invalid("goal page status mismatch"));}}
   if result.next_after_id.as_ref().is_some_and(|id|result.entries.last().map(|g|&g.id)!=Some(id)){return Err(Invalid("invalid goal page continuation"));}
  },
  Operation::GoalDelete{..}|Operation::GoalDeleteDirectory{..}=>{
   let result:DeleteResult=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid delete result"))?;
   if matches!(operation,Operation::GoalDelete{..}) && result.deleted!=1{return Err(Invalid("incomplete goal deletion"));}
  },
  Operation::GoalImport{goals}=>{
   let result:ImportResult=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid import result"))?;
   if result.imported!=goals.len(){return Err(Invalid("incomplete import result"));}
  },
  Operation::DatabaseInit{..}=>{
   let result:super::state::DatabaseResult=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid database result"))?;
   if result.format!="mrc-goal"||result.schema_version!=13{return Err(Invalid("invalid Goal database format"));}
  },
 }Ok(())
}

pub(super) fn required_nullable<'de,D,T>(deserializer:D)->Result<Option<T>,D::Error> where D:serde::Deserializer<'de>,T:Deserialize<'de>{Option::<T>::deserialize(deserializer)}
fn required_default(schema:&mut schemars::Schema){
 let required=schema.ensure_object().entry("required").or_insert(serde_json::json!([])).as_array_mut().expect("required fields");
 if !required.contains(&serde_json::json!("goal")){required.push(serde_json::json!("goal"));}
}

#[cfg(test)]
mod default_tests {
 use super::*;
 #[test] fn default_clear_requires_explicit_null() {
  assert!(serde_json::from_value::<Operation>(serde_json::json!({"op":"default_set"})).is_err());
  let operation:Operation=serde_json::from_value(serde_json::json!({"op":"default_set","goal":null})).unwrap();
  operation.validate().unwrap();
  let schema=crate::schemas::generated::<Operation>();
  let validator=jsonschema::validator_for(&schema).unwrap();
  assert!(validator.is_valid(&serde_json::json!({"op":"default_set","goal":null})));
  assert!(!validator.is_valid(&serde_json::json!({"op":"default_set"})));
  assert!(!validator.is_valid(&serde_json::json!({"goal":null})));
  assert!(validate_result(&operation,&serde_json::json!({})).is_err());
  validate_result(&operation,&serde_json::json!({"goal":null})).unwrap();
 }
}

/// Structural validation of a Goal path index carried across public contracts.
pub fn validate_paths(entries:&[GoalPath])->Result<(),Invalid>{
   if entries.len()>MAX_PATHS || entries.iter().filter(|p|p.definition.working_directory).count()>1{return Err(Invalid("invalid goal paths index"));}
   let mut ids=std::collections::HashSet::new();
   let mut paths=std::collections::HashSet::new();
   for entry in entries{entry.validate()?;if !ids.insert(&entry.id)||!paths.insert(&entry.definition.path){return Err(Invalid("duplicate goal path"));}}
 Ok(())
}

#[cfg(test)]
mod active_tests {
 use super::*;
 use serde_json::json;
 #[test]
 fn status_requests_have_strict_boolean_revision_and_default_active_filter() {
  let op:Operation=serde_json::from_value(json!({"op":"goal_list","location":null,"after_id":null,"limit":1})).unwrap();
  let Operation::GoalList{status,..}=op else{panic!()};assert_eq!(status.active(),Some(true));
  for status in ["active","inactive","all"] {
   let op:Operation=serde_json::from_value(json!({"op":"goal_list","status":status,"location":null,"after_id":null,"limit":1})).unwrap();op.validate().unwrap();
  }
  let valid=json!({"op":"goal_active_set","goal":{"id":"g"},"active":false,"expected_revision":1});
  let op:Operation=serde_json::from_value(valid.clone()).unwrap();op.validate().unwrap();
  for field in ["active","expected_revision"] {
   let mut input=valid.clone();input.as_object_mut().unwrap().remove(field);assert!(serde_json::from_value::<Operation>(input).is_err());
  }
  let mut input=valid;input["active"]=json!(null);assert!(serde_json::from_value::<Operation>(input).is_err());
  let schema=request_schema();assert!(schema.to_string().contains("goal_active_set"));
 }
}
