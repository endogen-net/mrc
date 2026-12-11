//! Submit owns composition. Setup remains the only saved-profile reader.
use protocol::{TraceId, interfaces::invocation::Endpoint, output::Target};
use mrc_wire_session::{submit as api, setup};
use api::ToolComposition as Composition;
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;
use crate::adapter::{call,envelope,Failure};

pub async fn resolve(directory:&std::path::Path, profiles:&[api::ToolProfileReference],inline:&[(&str,&[api::InlineToolProfile])],endpoint:&Endpoint,setup_config:&setup::Config,targets:&[Target],trace:TraceId,id:Option<&str>,cancel:&CancellationToken,retention:&mrc_invocation::observation::RetentionSelection)->Result<api::ToolDefinition,Failure>{
 let mut composition=Composition::default();
 for profile in profiles {
  if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}
  let result:setup::ToolProfile=call(endpoint,"mrc-setup",envelope(targets,trace,id,"tool_profile_get",setup::ResolveInput{directory:directory.to_owned(),name:profile.name.clone(),account:None},setup_config),setup::MAX_RESPONSE,30,None,cancel,retention).await?;
  // The dependency adapter validates the product; verify selected identity/version here.
  if result.name!=profile.name{return Err(Failure::new("dependency_error"));}
  if profile.expected_revision.as_ref().is_some_and(|r|r!=&result.revision){return Err(Failure::new("conflict"));}
  composition.add(&profile.name,result.definition).map_err(composition_failure)?;
 }
 for (_,profiles) in inline {
  for profile in *profiles {
   if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}
   composition.add(&profile.name,profile.definition.clone()).map_err(composition_failure)?;
  }
 }
 Ok(composition.definition)
}

/// Reject identity conflicts before any saved-profile reads or tool discovery.
/// Identity is the explicit name, not content equality or executable overlap.
pub fn validate_selection(profiles:&[api::ToolProfileReference],inline:&[(&str,&[api::InlineToolProfile])])->Result<(),Failure>{
 let count=profiles.len()+inline.iter().map(|(_,p)|p.len()).sum::<usize>();
 if count>api::MAX_TOOL_PROFILES{return Err(Failure::invalid("tool_profiles","tool_profiles","Combined tool-profile selection exceeds 32 profiles"));}
 let mut names=BTreeMap::<&str,String>::new();
 let selections=profiles.iter().enumerate().map(|(i,p)|(p.name.as_str(),format!("runtime.tool_profiles[{i}]")))
  .chain(inline.iter().flat_map(|(source,profiles)|profiles.iter().enumerate().map(move |(i,p)|(p.name.as_str(),format!("{source}[{i}]")))));
 for (name,source) in selections {
  if let Some(previous)=names.insert(name,source.clone()){
   let mut failure=Failure::new("conflict").at("tool_selection");
   failure.facts.insert("reason".into(),format!("Tool profile {name:?} is selected more than once; remove one selection").into());
   failure.details=Some(serde_json::json!({"reason":"duplicate_tool_profile","profile":name,"sources":[previous,source]}));
   return Err(failure);
  }
 }
 Ok(())
}

fn composition_failure(error:api::ToolCompositionFailure)->Failure {
 if error.details.as_ref().is_some_and(|d|d["reason"]=="history_reader_conflict"){
  return Failure::invalid("tool_selection","history_reader","Several tool profiles claim the conversation history reader");
 }
 let mut failure=Failure::new(error.code);failure.details=error.details;failure
}

#[cfg(test)]
mod tests {
 use super::*;
 use serde_json::json;
 fn definition(paths:&[&str],config:serde_json::Value)->api::ToolDefinition{
  api::ToolDefinition{history_reader:None,tool_binaries:paths.iter().map(|p|p.into()).collect(),tool_config:serde_json::from_value(config).unwrap()}
 }
 #[test]
 fn inline_profile_identity_and_combined_selection_bounds(){
  let profiles=(0..32).map(|i|api::InlineToolProfile{name:format!("inline-{i}"),definition:api::ToolDefinition::default()}).collect::<Vec<_>>();
  validate_selection(&[],&[("input.inline_tool_profiles",&profiles)]).unwrap();
  let referenced=vec![api::ToolProfileReference{name:"saved".into(),expected_revision:None}];
  assert_eq!(validate_selection(&referenced,&[("input.inline_tool_profiles",&profiles)]).unwrap_err().code,"input_invalid");
  // Identical content does not make differently named profiles duplicates.
  assert!(validate_selection(&[],&[("input.inline_tool_profiles",&profiles[..2])]).is_ok());
  let repeated=vec![profiles[0].clone(),profiles[0].clone()];
  assert_eq!(validate_selection(&[],&[("goal.inline_tool_profiles",&repeated)]).unwrap_err().details.unwrap()["sources"],json!(["goal.inline_tool_profiles[0]","goal.inline_tool_profiles[1]"]));
 }
 #[test]
 fn additive_deduplicated_and_first_occurrence_order(){
  let mut c=Composition::default();
  c.add("base",definition(&["exec","files"],json!({"files":{"limit":10}}))).unwrap();
  c.add("programming",definition(&["files","git"],json!({"files":{"limit":10},"git":{}}))).unwrap();
  assert_eq!(c.definition.tool_binaries.iter().map(|p|p.to_str().unwrap()).collect::<Vec<_>>(),["exec","files","git"]);
  assert_eq!(c.definition.tool_config.len(),2);
 }
 #[test]
 fn omitted_config_is_not_an_override_and_objects_are_not_deep_merged(){
  for reverse in [false,true]{
   let mut c=Composition::default();
   let mut inputs=vec![("base",definition(&["files"],json!({}))),("programming",definition(&["files"],json!({"files":{"option":true}})))];
   if reverse{inputs.reverse();}
   for (name,d) in inputs{c.add(name,d).unwrap();}
   assert_eq!(c.definition.tool_config["files"],json!({"option":true}));
   let error=c.add("other",definition(&["files"],json!({"files":{"different":true}}))).unwrap_err();
   assert_eq!(error.code,"conflict");assert_eq!(error.details.unwrap()["profiles"],json!(["programming","other"]));
  }
 }
 #[test]
 fn explicit_empty_configuration_conflicts_with_nonempty(){
  let mut c=Composition::default();c.add("a",definition(&["files"],json!({"files":{}}))).unwrap();
  assert!(c.add("b",definition(&["files"],json!({"files":{"x":1}}))).is_err());
 }
 #[test]
 fn combined_limits_are_not_bypassed(){
  let mut c=Composition::default();let paths=(0..4096).map(|i|format!("tool-{i}")).collect::<Vec<_>>();
  c.add("a",api::ToolDefinition{history_reader:None,tool_binaries:paths.into_iter().map(Into::into).collect(),tool_config:BTreeMap::new()}).unwrap();
  assert_eq!(c.add("b",definition(&["extra"],json!({}))).unwrap_err().code,"input_limit");
 }
}

/// Reusable submission tools inherit only the Setup environment that resolves
/// destination profiles, never the calling runtime's Auth or account. Explicit
/// other Setup endpoints/configurations remain independently bound.
pub fn bind_submission_setup(tools:&mut api::ToolDefinition,endpoint:&Endpoint,config:&setup::Config)->Result<(),Failure>{
 for tool in tools.tool_config.values_mut(){
  for path in ["/runtime/submission","/flow/runtime/submission"] {
   if let Some(submission)=tool.pointer_mut(path).and_then(serde_json::Value::as_object_mut){
    let same=submission.get("setup_endpoint")==Some(&serde_json::to_value(endpoint).expect("endpoint"));
    if same && submission.get("setup_config").is_none_or(|v|v.as_object().is_some_and(|m|m.is_empty())) {
     submission.insert("setup_config".into(),serde_json::to_value(config).expect("Setup config"));
    }
    // Legacy submit Auth fields are accepted for compatibility but have no
    // authority over a destination profile; do not propagate them into tools.
    submission.remove("auth_endpoint");submission.remove("auth_directory");
   }
  }
 }
 Ok(())
}

#[cfg(test)] mod submission_setup_tests {
 use super::*;use serde_json::json;
 #[test] fn tools_inherit_setup_context_not_caller_auth_and_preserve_explicit_destinations(){
  let endpoint:Endpoint=serde_json::from_value(json!({"command":"/setup","args":[]})).unwrap();
  let config:setup::Config=serde_json::from_value(json!({"resources":{"auth":{"directory":"/environment/auth"}}})).unwrap();
  let mut tools=api::ToolDefinition::default();
  tools.tool_config.insert("/runtime".into(),json!({"runtime":{"submission":{"setup_endpoint":endpoint,"auth_endpoint":{"command":"/caller-auth"},"auth_directory":"/caller/auth"}}}));
  tools.tool_config.insert("/flow".into(),json!({"flow":{"runtime":{"submission":{"setup_endpoint":endpoint}}}}));
  tools.tool_config.insert("/other".into(),json!({"runtime":{"submission":{"setup_endpoint":{"command":"/other-setup","args":[]},"setup_config":{"resources":{"auth":{"directory":"/other/auth"}}}}}}));
  bind_submission_setup(&mut tools,&endpoint,&config).unwrap();
  let runtime=&tools.tool_config["/runtime"]["runtime"]["submission"];
  assert_eq!(runtime["setup_config"]["resources"]["auth"]["directory"],"/environment/auth");
  assert!(runtime.get("auth_endpoint").is_none());assert!(runtime.get("auth_directory").is_none());
  assert_eq!(tools.tool_config["/flow"]["flow"]["runtime"]["submission"]["setup_config"],json!(config));
  assert_eq!(tools.tool_config["/other"]["runtime"]["submission"]["setup_config"]["resources"]["auth"]["directory"],"/other/auth");
 }
}
