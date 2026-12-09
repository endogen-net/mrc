//! Build a selection package. Resolve the profile only in Submit.
use protocol::{TraceId, validation::Validate, interfaces::invocation::Endpoint};
use mrc_wire_session::{goal::{Goal,Selector}, submit, run};
use mrc_wire_provider::turn;
use mrc_wire_host::host::Invocation;
use crate::{failure::Failure,goals::Goals};
use std::path::{Path,PathBuf};
pub fn executable(name:&str)->Result<PathBuf,Failure>{
 resolve_executable(name,std::env::var_os("MRC_COMPONENT_BIN_DIRECTORY"),std::env::var_os("PATH"))
}
fn resolve_executable(name:&str,directory:Option<std::ffi::OsString>,paths:Option<std::ffi::OsString>)->Result<PathBuf,Failure>{
 use std::os::unix::fs::PermissionsExt;
 let explicit=Path::new(name);
 if explicit.is_absolute(){return Ok(explicit.into());}
 if let Some(directory)=directory {
  let path=PathBuf::from(directory).join(name);
  if path.is_absolute() && path.is_file(){return Ok(path);}
  return Err(Failure::new("endpoint_spawn_failed",false).message(format!("Cannot locate executable `{name}` in MRC_COMPONENT_BIN_DIRECTORY.")).context("component",name).context("lookup","MRC_COMPONENT_BIN_DIRECTORY").context("path",path));
 }
 paths.and_then(|paths|std::env::split_paths(&paths).map(|p|p.join(name)).find(|p|p.is_absolute()&&p.metadata().is_ok_and(|m|m.is_file()&&m.permissions().mode()&0o111!=0))).ok_or_else(||Failure::new("endpoint_spawn_failed",false).message(format!("Cannot locate executable `{name}` in PATH.")).context("component",name).context("lookup","PATH"))
}
pub fn endpoint(name:&str)->Result<Endpoint,Failure>{Ok(Endpoint{client:None,ssh:None, discovery:None,command:executable(name)?,args:vec!["invoke".into()]})}
pub enum Submission {
 Run{prompt:String,carry_forward:Option<run::CarryForward>},
 Consolidate,
}
impl Submission {
 fn fields(self)->(&'static str,String,Option<run::CarryForward>){
  match self {
   Self::Run{prompt,carry_forward}=>("run",prompt,carry_forward),
   Self::Consolidate=>("consolidate",String::new(),None),
  }
 }
}
pub fn submission(goals:&Goals,directory:&Path,goal:&Goal,submission:Submission,trace:TraceId,broker:&Path,overrides:submit::Overrides,auth_directory:&Path,setup_config:serde_json::Value)->Result<Invocation,Failure>{
 submission_with_revision(goals,directory,goal,None,submission,trace,broker,overrides,auth_directory,setup_config)
}
pub fn submission_with_revision(goals:&Goals,directory:&Path,goal:&Goal,expected_revision:Option<i64>,submission:Submission,trace:TraceId,broker:&Path,overrides:submit::Overrides,auth_directory:&Path,setup_config:serde_json::Value)->Result<Invocation,Failure>{
 let (operation,prompt,carry)=submission.fields();
 goal.resources.session_id.as_deref().ok_or_else(||Failure::new("input_invalid",false).context("missing","session_id"))?;
 // Submit resolves Goal and Setup at dispatch. A launcher can pin its selected Goal.
 let payload=serde_json::json!({
  "protocol":"mrc-component","version":1,"trace_id":trace,"operation":operation,
  "input":{
   "selection":submit::Selection::Goal{endpoint:goals.endpoint.clone(),config:mrc_wire_session::goal::Config{database_path:goals.database.clone()},goal:Selector::Id{id:goal.id.clone()},expected_revision},
   "runtime":submit::Runtime::Profile{directory:directory.into(),name:None,expected_revision:None},
   "prompt":prompt,"carry_forward":carry,"overrides":overrides
  },
  "config":{
   "output_broker":broker,"auth_directory":auth_directory,"setup_config":setup_config,
   "setup_endpoint":endpoint("mrc-setup")?,"auth_endpoint":endpoint("mrc-auth")?,"consolidate_endpoint":endpoint("mrc-consolidate")?,
   "output_mode":turn::OutputMode::Single
  }
 });
 let request:submit::Request=serde_json::from_value(payload).map_err(|e|Failure::new("input_invalid",false).native_error(&e))?;
 request.validate().map_err(|_|Failure::new("input_invalid",false))?;
 Ok(Invocation{reporting_component:Some("mrc-submit".into()),retention:protocol::interfaces::invocation::Retention::Prepared,endpoint:endpoint("mrc-submit")?,cwd:None,payload:serde_json::to_value(request).map_err(|_|Failure::new("input_invalid",false))?})
}

#[cfg(test)]
mod tests {
 use super::*;
 #[test]
 fn missing_executable_names_the_component_and_lookup(){
  for paths in [None,Some(std::ffi::OsString::new())] {
   let failure=resolve_executable("mrc-goal",None,paths).unwrap_err();
   assert_eq!(failure.code,"endpoint_spawn_failed");
   assert!(failure.code.parse::<protocol::message::ErrorCode>().is_ok());
   assert_eq!(failure.message.as_deref(),Some("Cannot locate executable `mrc-goal` in PATH."));
   assert_eq!(failure.facts["component"],"mrc-goal");
   assert_eq!(failure.facts["lookup"],"PATH");
   assert!(!failure.uncertain);
  }
 }
 #[test]
 fn explicit_directory_does_not_fall_back_to_path(){
  let failure=resolve_executable("sh",Some("/nonexistent-mrc-test-directory".into()),Some("/bin:/usr/bin".into())).unwrap_err();
  assert_eq!(failure.facts["lookup"],"MRC_COMPONENT_BIN_DIRECTORY");
  assert_eq!(failure.message.as_deref(),Some("Cannot locate executable `sh` in MRC_COMPONENT_BIN_DIRECTORY."));
 }
 #[test]
 fn absolute_executable_and_path_lookup_are_unchanged(){
  assert_eq!(resolve_executable("/explicit/mrc-goal",None,None).unwrap(),PathBuf::from("/explicit/mrc-goal"));
  assert!(resolve_executable("sh",None,Some("/bin:/usr/bin".into())).unwrap().is_absolute());
 }
 #[test]
 fn consolidation_is_an_operation_not_a_conversational_prompt(){
  let (operation,prompt,carry)=Submission::Consolidate.fields();
  assert_eq!(operation,"consolidate");assert!(prompt.is_empty());assert!(carry.is_none());
 }
 #[test]
 fn ordinary_submission_keeps_its_prompt(){
  let (operation,prompt,carry)=Submission::Run{prompt:"hello".into(),carry_forward:None}.fields();
  assert_eq!(operation,"run");assert_eq!(prompt,"hello");assert!(carry.is_none());
 }
}
