//! Resolve selected public inputs once and freeze the owner invocation.
use mrc_wire_session::{submit as api, goal, setup, run, consolidate};
use mrc_wire_provider::{auth, turn};
use mrc_wire_context::context;
use protocol::interfaces::invocation::Endpoint;
use serde_json::{Value,json};
use protocol::validation::Validate;
use tokio_util::sync::CancellationToken;
use crate::adapter::{call,envelope,Failure};
pub struct Prepared {pub retention:mrc_invocation::observation::RetentionSelection,pub endpoint:Endpoint,pub cwd:Option<String>,pub request:Value,pub turn_number:Option<u64>}
fn replacement(runtime:&api::RuntimeDefinition,config:&api::Config,operation:&str)->Option<protocol::interfaces::invocation::Replacement>{
 let (component,endpoint)=match operation{
  "recover"=>return None,
  "consolidate"=>("mrc-consolidate",&config.consolidate_endpoint),
  _=>("mrc-run",&runtime.run_endpoint),
 };
 Some(protocol::interfaces::invocation::Replacement{component:component.into(),ssh:endpoint.ssh.is_some()})
}
/// None is successful acknowledgement-only preparation; Some transfers to a runtime.
pub async fn prepare(request:api::Request,cancel:&CancellationToken,boundary:&mut crate::error_path::Boundary)->Result<Option<Prepared>,Failure>{
 let mut retention=mrc_invocation::observation::RetentionSelection::disabled();
 let mut request=request.0;let trace=request.trace_id;let id=request.request_id.as_deref();
 let publisher=crate::publication::Publisher::new(&request.output_targets,trace,"mrc-submit",&format!("{}",std::process::id()));
 publisher.emit_surface(protocol::output::Kind::Lifecycle,"preparation.started",&json!({"operation":request.operation}));
 let mut input=request.input;let config=request.config;
 let mut paths=Vec::new();
 let mut scope_id=None;let mut instructions=String::new();
 let goal=match input.selection {
  api::Selection::Goal{endpoint,config,goal:selector,expected_revision}=>{
   let result:Value=call(&endpoint,"mrc-goal",envelope(&request.output_targets,trace,id,"goal_get",json!({"goal":&selector}),&config),goal::MAX_RESPONSE,30,None,cancel,&retention).await?;
   let goal=serde_json::from_value::<goal::GoalResult>(result).map_err(|_|Failure::new("dependency_error"))?.goal;
   goal.validate().map_err(|_|Failure::new("dependency_error"))?;
   if !match &selector{goal::Selector::Id{id}=>id==&goal.id,goal::Selector::Name{name}=>name==&goal.definition.name}{return Err(Failure::new("dependency_error"));}
   if let Some(expected)=expected_revision && expected!=goal.revision {
    let mut error=Failure::new("conflict");
    error.facts.insert("reason".into(),json!("The selected Goal changed. Reopen the client from the intended source before submitting again."));
    error.facts.insert("expected_revision".into(),json!(expected));
    error.facts.insert("observed_revision".into(),json!(goal.revision));
    return Err(error);
   }
   if !goal.active && request.operation!="recover"{return Err(Failure::new("goal_inactive"));}
   let path_reply:Value=call(&endpoint,"mrc-goal",envelope(&request.output_targets,trace,id,"goal_path_list",json!({"goal":{"id":goal.id}}),config),goal::MAX_RESPONSE,30,None,cancel,&retention).await?;
   goal::validate_result(&goal::Operation::GoalPathList{goal:goal::Selector::Id{id:goal.id.clone()}},&path_reply).map_err(|_|Failure::new("dependency_error"))?;
   let path_result:goal::PathsResult=serde_json::from_value(path_reply).map_err(|_|Failure::new("dependency_error"))?;
   if path_result.goal_id!=goal.id{return Err(Failure::new("dependency_error"));}
   scope_id=Some(goal.definition.scope_id.clone());instructions=goal.definition.instructions.clone();
   // Resolve organizer metadata to ordinary context inputs at this entry boundary.
   paths=path_result.entries.into_iter().map(|p|protocol::location::Location{path:p.definition.path,description:p.definition.description,working_directory:p.definition.working_directory}).collect();
   Some(goal)
  },
  api::Selection::Scoped{scope_id:id,instructions:p,paths:locations}=>{scope_id=Some(id);instructions=p;paths=locations;None},
  api::Selection::Standalone{}=>None,
 };
 // Resolve the destination's Auth before account selection. Both CLI and tool
 // submissions use this path; the caller's Auth configuration is not consulted.
 let mut selected_runtime=input.runtime;
 let binding=match &mut selected_runtime {
  api::Runtime::Snapshot{..}=>None,
  api::Runtime::Profile{directory,name,expected_revision}=>{
   let selected=match (name.as_ref(),goal.as_ref()) {
    (Some(name),Some(goal)) if name!=&goal.definition.runtime_ref=>return Err(Failure::new("conflict")),
    (Some(name),_)=>name.clone(),(None,Some(goal))=>goal.definition.runtime_ref.clone(),
    _=>return Err(Failure::invalid("runtime_selection","input.runtime.name","A standalone profile submission requires an explicit runtime profile name")),
   };
   let result:setup::ProfileAuth=call(&config.setup_endpoint,"mrc-setup",envelope(&request.output_targets,trace,id,"profile_auth_get",setup::ResolveInput{directory:directory.clone(),name:selected.clone(),account:None},&config.setup_config),setup::MAX_RESPONSE,30,None,cancel,&retention).await?;
   if result.name!=selected{return Err(Failure::new("dependency_error"));}
   if expected_revision.as_ref().is_some_and(|r|r!=&result.revision){return Err(Failure::new("conflict"));}
   *name=Some(selected);*expected_revision=Some(result.revision.clone());
   Some(result)
  },
 };
 let (auth_endpoint,auth_directory)=match (&binding,&selected_runtime) {
  (Some(binding),_)=>(binding.endpoint.clone(),Some(binding.directory.clone())),
  (_,api::Runtime::Snapshot{definition})=>(definition.auth_endpoint.clone(),definition.auth_directory.clone()),
  _=>unreachable!(),
 };
 let selected_account=input.overrides.account.as_ref().or_else(||goal.as_ref().and_then(|g|g.definition.account.as_ref()));
 let account=match selected_account {
  Some(account)=>account.clone(),
  None=>match &selected_runtime {
   api::Runtime::Snapshot{definition} if goal.is_none()=>definition.account.clone(),
   _=>{
    let result:auth::DefaultResult=call(&auth_endpoint,"mrc-auth",envelope(&request.output_targets,trace,id,"default_get",json!({}),auth::Config{directory:auth_directory.clone().ok_or_else(||Failure::invalid("account_selection","runtime.auth_directory","Destination Auth default selection requires a resolved binding"))?}),auth::MAX_RESPONSE_BYTES,30,None,cancel,&retention).await?;
    result.default_account.ok_or_else(||Failure::invalid("account_selection","account","No account override, Goal account, or destination Auth default is selected"))?
   },
  },
 };
 let mut provenance=api::ResolvedRuntime::Snapshot{};
 let mut runtime=match selected_runtime {
  api::Runtime::Snapshot{mut definition}=>{definition.account=account.clone();definition},
  api::Runtime::Profile{directory,name,expected_revision}=>{
   let name=name.expect("selected runtime name");
   let result:setup::Profile=call(&config.setup_endpoint,"mrc-setup",envelope(&request.output_targets,trace,id,"profile_get",setup::ResolveInput{directory,name:name.clone(),account:Some(account.clone())},&config.setup_config),setup::MAX_RESPONSE,30,None,cancel,&retention).await?;
   result.validate().map_err(|_|Failure::new("dependency_error"))?;
   if result.name!=name{return Err(Failure::new("dependency_error"));}
   if expected_revision.as_ref().is_some_and(|revision|revision!=&result.revision){return Err(Failure::new("conflict"));}
   provenance=api::ResolvedRuntime::Profile{name:result.name,revision:result.revision};
   result.runtime
  },
 };
 runtime.auth_endpoint=auth_endpoint;
 runtime.auth_directory=auth_directory;
 if request.operation!="recover" && matches!(&input.submission.path,run::SubmissionPath::Queue) && !runtime.queue {
  return Err(Failure::invalid("queue_selection","runtime.queue","Selected runtime does not configure Queue"));
 }
 retention=boundary.establish(runtime.error_socket.as_deref(),cancel).await?;
 boundary.handoff_selection(runtime.caller_error_socket.as_deref(),replacement(&runtime,&config,&request.operation),&retention,cancel).await?;
 validate_recording(&runtime,scope_id.is_some(),&request.operation)?;
 // Acknowledgement-only work resolves the same owners, but needs no model/tools/Context.
 if request.operation=="recover" {
  recover_previous(&mut input.submission,scope_id.as_deref(),&runtime,&request.output_targets,trace,id,cancel,&retention).await?;
  return Ok(None);
 }
 let inline=[("goal.inline_tool_profiles",goal.as_ref().map(|g|g.definition.inline_tool_profiles.as_slice()).unwrap_or_default()),("input.inline_tool_profiles",input.inline_tool_profiles.as_slice())];
 crate::tools::validate_selection(&runtime.tool_profiles,&inline)?;
 crate::output_routes::prepare(&mut request.output_targets,&runtime.output_locations,config.output_broker.as_deref(),cancel).await?;
 let tool_targets=runtime.execution.tool_targets().map_err(|error|Failure::invalid("tool_selection","runtime.execution","Invalid Gate tool-family declarations").native(&error))?;
 let mut tools=crate::tools::resolve(&runtime.tool_directory,&runtime.tool_profiles,&inline,&config.setup_endpoint,&config.setup_config,&request.output_targets,trace,id,cancel,&retention).await?;
 crate::tools::bind_submission_setup(&mut tools,&config.setup_endpoint,&config.setup_config)?;
 let uses_goal_scratch=goal.is_some() && tools.tool_config.values().any(|config|
     matches!(config.pointer("/scratch/kind").and_then(Value::as_str),Some("goal"|"compare")));
 crate::gate_routes::prepare_for_goal(&mut runtime.execution,uses_goal_scratch,cancel).await?;
 // Scope Goal Scratch to the selected Goal, including in stored/inline tool profiles.
 let goal_id=goal.as_ref().map(|g|g.id.as_str());
 let mut omitted=std::collections::BTreeSet::new();
 for (path,config) in &mut tools.tool_config {
  // Terminal scope comes from the selected Goal, never from a saved profile.
  if config.get("tmux").is_some_and(Value::is_object) {
   config["tmux"]=goal_id.map_or_else(||json!({}),|id|json!({"goal_id":id}));
  }
  if let Some(binding)=config.get_mut("scratch").and_then(Value::as_object_mut) {
   binding.remove("owner");
   binding.remove("goal_database");
   binding.remove("goal_id");
   if let Some(id)=goal_id {binding.insert("goal_id".into(),json!(id));}
   else if binding.get("kind").and_then(Value::as_str)==Some("goal"){omitted.insert(path.clone());}
   if binding.get("kind").and_then(Value::as_str)!=Some("run") {
    if let Some(socket)=runtime.execution.runtime.gate_sockets.get("goal_scratch") {
     config["goal_scratch_gate"]=json!({"socket_path":socket,
      "adapter_binary":std::path::Path::new(path).with_file_name("mrc-runtime-invoke")});
    }
   }
  }
 }
 tools.tool_config.retain(|path,_|!omitted.contains(path));
 tools.tool_binaries.retain(|path|!omitted.contains(path.to_string_lossy().as_ref()));
 crate::operator_terminal::bind(&mut tools,input.overrides.terminal_attachment.as_ref(),&input.submission.path,
  runtime.run_endpoint.ssh.as_ref(),runtime.execution.execute_endpoint.ssh.as_ref());
 if goal.is_some() || !paths.is_empty() {
  runtime.execution.workdir=Some(paths.iter().find(|p|p.working_directory)
   .map(|p|p.path.clone()).unwrap_or_else(||"/".into()));
 }
 // Explicit overrides win over Goal selections; absent selections preserve runtime defaults.
 if let Some(model)=input.overrides.model.or_else(||goal.as_ref().and_then(|g|g.definition.model.clone())){runtime.execution.settings.model=model;}
 if let Some(effort)=input.overrides.effort.or_else(||goal.as_ref().and_then(|g|g.definition.reasoning_effort.clone())){runtime.execution.settings.reasoning_effort=effort;}
 if let Some(summary)=input.overrides.reasoning_summary{runtime.execution.settings.reasoning_summary=summary;}
 if let Some(format)=input.overrides.output_format{runtime.execution.settings.output_format=Some(format);}
 runtime.account=account;
 publisher.emit_surface(protocol::output::Kind::Data,"selection.resolved",&api::ResolvedSelection{
  runtime:provenance,workdir:runtime.execution.workdir.clone(),max_model_invocations:runtime.execution.max_turns,
 });
 let credentials=run::CredentialSelection::Auth{source:run::CredentialSource{directory:runtime.auth_directory.clone(),endpoint:runtime.auth_endpoint.clone(),account_id:runtime.account.clone()}};
 if request.operation=="consolidate" {
  let scope_id=scope_id.ok_or_else(||Failure::invalid("consolidation","input.selection","Consolidation requires a history scope"))?;
  let consolidation_config=consolidate::Config{context:runtime.context.ok_or_else(||Failure::invalid("consolidation","runtime.context","Consolidation requires Context configuration"))?,run_endpoint:runtime.run_endpoint,credentials,execution:runtime.execution.with_tools(tools),cwd:runtime.launch_cwd.clone()};
  let mut prepared=envelope(&request.output_targets,trace,id,"consolidate",consolidate::Input{scope_id,instructions,paths},consolidation_config);prepared["result_delivery"]=json!(request.result_delivery);
  return Ok(Some(Prepared{retention,endpoint:config.consolidate_endpoint,cwd:runtime.launch_cwd,request:prepared,turn_number:None}));
 }
 let window=match (&runtime.context,scope_id.as_deref()){
  (Some(ctx),Some(scope))=>crate::history::select(&runtime,ctx,&tools,scope)?,
  _=>None,
 };
 if window.is_some(){crate::history::note_format(&mut runtime.execution.settings)?;}
 if let Some(target)=&input.overrides.investigation_target {
  if target.is_empty()||target.len()>64||!target.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'){return Err(Failure::invalid("selection","investigation_target","Invalid investigation target"));}
  instructions.push_str(&format!("\nCurrent investigation target: {target}. Use it for ambiguous operational requests. An explicit request for a different target takes precedence."));
 }
 if tool_targets.values().any(|v|*v==run::ToolAccess::Required) && tools.tool_binaries.is_empty(){
  return Err(Failure::invalid("tool_selection","tool_profiles","Routed components require a selected tool family or an explicit tool_less_targets entry"));
 }
 let mut prepared_window=None;
 // Only explicit recovery acknowledges an orphaned pending interaction. No startup replay.
 recover_previous(&mut input.submission,scope_id.as_deref(),&runtime,&request.output_targets,trace,id,cancel,&retention).await?;
 if input.submission.previous_trace_id.is_some() && runtime.recording.is_some() && let Some(previous_id)=&input.submission.previous_interaction_id {
  let scope_id=scope_id.as_ref().ok_or_else(||Failure::invalid("recovery","input.selection","A prior scoped interaction reference requires a history scope"))?;
  input.prompt=format!("Previous State interaction reference: {previous_id} (scope {}).\n\n{}",scope_id,input.prompt);
  if input.prompt.len()>api::MAX_PROMPT {return Err(Failure::new("input_limit"));}
 }
 let (history,item,head,turn_number)=if let Some(context)=&runtime.context {
  let scope_id=scope_id.as_ref().ok_or_else(||Failure::invalid("context_build","input.selection","Context construction requires a history scope"))?;
  if input.carry_forward.is_some(){return Err(Failure::invalid("context_build","input.carry_forward","Carry-forward history cannot be combined with Context construction"));}
  let mut prepared_request=envelope(&request.output_targets,trace,id,"build",json!({"scope_id":scope_id,"additional_instructions":instructions,"paths":paths,"instructions":runtime.execution.settings.instructions,"prompt":input.prompt,"policies":context.policies}),&context.config);
  if let Some((w,_))=&window{prepared_request["input"]["window"]=json!(w);}
  let mut result:context::ResultData=call(&context.endpoint,"mrc-context",prepared_request,context::MAX_OUTPUT,if context.config.build_timeout_seconds==0{0}else{context.config.build_timeout_seconds+5},runtime.launch_cwd.as_deref(),cancel,&retention).await?;
  if &result.sources.scope_id!=scope_id || !result.sources.history.complete || result.replay.projection!=context.config.history_projection {return Err(Failure::new("dependency_error"));}
  match (window,result.windows.take()){
   (Some((w,binary)),Some(stats)) if w.recent==stats.recent.limit && w.notes==stats.notes.limit && stats.recent.items<=w.recent && stats.notes.items<=w.notes=>{
    prepared_window=Some(run::PreparedWindow{scope_bound:tools.history_reader.as_ref().is_some_and(|r|r.scope_id.is_some()),reader:w.reader,binary,stats});
   },
   (None,None)=>{},
   _=>return Err(Failure::invalid("context_build","window","Context did not confirm the selected history projection")),
  }
  let boundary=result.sources.consolidation.as_ref().map_or(0,|c|c.coverage.through_ordinal);
  let number=if let Some(w)=&prepared_window{
   let h=&result.sources.history;
   if boundary>h.through_ordinal || h.after_ordinal!=boundary.max(h.through_ordinal.saturating_sub(w.stats.recent.limit))
       || w.stats.notes.items!=(h.after_ordinal-boundary).min(w.stats.notes.limit)
       || h.interactions.len() as u64!=h.through_ordinal-h.after_ordinal{
    return Err(Failure::new("dependency_error"));
   }
   h.through_ordinal.checked_sub(boundary).and_then(|n|n.checked_add(1)).ok_or_else(||Failure::new("dependency_error"))?
  }else{next_turn(&result.sources.history)?};
  let item=result.history.pop().ok_or_else(||Failure::new("dependency_error"))?;
  if !matches!(&item,context::Item::Message{message} if message.role=="user"&&message.content==input.prompt){return Err(Failure::new("dependency_error"));}
  runtime.execution.settings.instructions=result.instructions;
  let history=result.history.into_iter().map(entry).collect();
  (history,entry(item),Some(i64::try_from(result.sources.history.through_ordinal).map_err(|_|Failure::new("dependency_error"))?),Some(number))
 }else{
  let governing=&mut runtime.execution.settings.instructions;
  if !instructions.is_empty(){
   if !governing.is_empty(){governing.push_str("\n\n");}
   governing.push_str("# Goal instructions\n\n");governing.push_str(&instructions);
  }
  if !paths.is_empty(){
   if !governing.is_empty(){governing.push_str("\n\n");}
   governing.push_str("# Goal locations\n\n");governing.push_str(&serde_json::to_string(&paths).expect("locations serialize"));
  }
  (input.carry_forward.map(|c|c.history).unwrap_or_default(),turn::Entry::Message{message:turn::Message{role:turn::Role::User,content:input.prompt}},None,None)
 };

 let recording=runtime.recording.map(|r|->Result<_,Failure>{
  let scope=match &scope_id {Some(scope_id)=>run::Scope::Scoped{scope_id:scope_id.clone(),expected_history_head:head.ok_or_else(||Failure::invalid("recording_validation","history_head","Scoped recording requires a history head from Context"))?},None=>run::Scope::Standalone};
  Ok(run::RecordingConfig{submission:input.submission.clone(),actor:input.actor.clone(),state_endpoint:r.state_endpoint,database_path:r.database_path,busy_timeout_ms:r.busy_timeout_ms,scope,timeout_seconds:r.timeout_seconds})
 }).transpose()?;
 runtime.execution.output_mode=config.output_mode;

 let execution=runtime.execution.with_tools(tools);
 run::validate_execution(&execution).map_err(|error|Failure::invalid("execution_validation","runtime.execution","The composed execution configuration is invalid").native(&error))?;
 let control=crate::control_routes::prepare(request.mailbox.clone(),&runtime.run_endpoint,trace,cancel).await?;
 let run_config=run::Config{include_evidence:false,credentials,return_context:runtime.context.is_none(),execution,recording};
 let mut prepared=envelope(&request.output_targets,trace,id,"run",run::Input{tool_targets,history_window:prepared_window,history,items:vec![item],turn_number},run_config);
 if let Some(binding)=control{prepared["mailbox"]=json!(binding); }
 prepared["result_delivery"]=json!(request.result_delivery);
 if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}
 Ok(Some(Prepared{retention,endpoint:runtime.run_endpoint,cwd:runtime.launch_cwd,request:prepared,turn_number}))
}


/// Equal endpoint/path strings establish a shared State selection only from the
/// same caller host. Recovery also invokes State directly from Submit. Until the
/// contracts carry State authority identity, admit scoped recording only with
/// local callers; do not infer co-location from SSH aliases or nested routes.
fn validate_recording(runtime:&api::RuntimeDefinition,scoped:bool,operation:&str)->Result<(),Failure>{
 if !scoped || operation=="consolidate" {return Ok(());}
 let Some(recording)=&runtime.recording else{return Ok(());};
 if runtime.run_endpoint.ssh.is_some(){return Err(Failure::invalid("recording_validation","runtime.run_endpoint.ssh","Scoped recording and recovery require Run local to Submit; State authority equivalence is not established for SSH Run"));}
 // Acknowledgement-only recovery uses the selected recording source, not Context.
 if operation=="recover" {return Ok(());}
 let context=runtime.context.as_ref().ok_or_else(||Failure::invalid("recording_validation","runtime.context","Scoped recording requires Context configuration"))?;
 if context.endpoint.ssh.is_some(){return Err(Failure::invalid("recording_validation","runtime.context.endpoint.ssh","Scoped recording requires Context local to Submit; State authority equivalence is not established for SSH Context"));}
 let source=&context.config.state;
 if recording.database_path!=source.config.database_path {return Err(Failure::invalid("recording_validation","runtime.recording.database_path","Recording and Context must use the same State database"));}
 if recording.state_endpoint.command.as_os_str()!=source.endpoint.command.as_os_str() || recording.state_endpoint.args!=source.endpoint.args || recording.state_endpoint.ssh!=source.endpoint.ssh {return Err(Failure::invalid("recording_validation","runtime.recording.state_endpoint","Recording and Context must use the same State endpoint"));}
 Ok(())
}

fn entry(item:context::Item)->turn::Entry {
 match item {
  context::Item::Message{message}=>turn::Entry::Message{message:turn::Message{role:if message.role=="user"{turn::Role::User}else{turn::Role::Assistant},content:message.content}},
  context::Item::Continuation{continuation}=>turn::Entry::Continuation{continuation:json!({"version":continuation.version,"provider":continuation.provider,"output":continuation.output})},
  context::Item::ToolResult{id,output}=>turn::Entry::ToolResult{id,output},
 }
}

// Use persisted coverage, not replay item count (one interaction can have many items).
fn next_turn(history: &context::HistoryCoverage) -> Result<u64, Failure> {
 history.through_ordinal.checked_sub(history.after_ordinal)
  .and_then(|count| count.checked_add(1))
  .ok_or_else(|| Failure::new("dependency_error"))
}

#[cfg(test)]
mod numbering_tests {
 use super::*;
 #[test]
 fn numbering_uses_persisted_history_and_resets_at_consolidation() {
  let mut history = context::HistoryCoverage {after_ordinal:0,through_ordinal:88,complete:true,interactions:vec![]};
  assert_eq!(next_turn(&history).unwrap(),89);
  history.after_ordinal=88;
  assert_eq!(next_turn(&history).unwrap(),1);
  history.through_ordinal=90;
  assert_eq!(next_turn(&history).unwrap(),3);
 }
 #[test]
 fn inconsistent_coverage_is_rejected() {
  let history=context::HistoryCoverage {after_ordinal:2,through_ordinal:1,complete:true,interactions:vec![]};
  assert!(next_turn(&history).is_err());
 }
 #[test]
 fn recording_placement_checks_only_active_recording_callers() {
  let example:Value=serde_json::from_str(include_str!("../../../tests/components/submit/fixtures/standalone.json")).unwrap();
  let mut value=example["input"]["runtime"]["definition"].clone();
  value["run_endpoint"]["ssh"]=json!({"ssh_binary":"/usr/bin/ssh","config_file":"/dev/null","destination":"remote"});
  let remote_without_recording:api::RuntimeDefinition=serde_json::from_value(value.clone()).unwrap();
  assert!(validate_recording(&remote_without_recording,true,"run").is_ok());
  value["recording"]=json!({"state_endpoint":{"command":"/usr/bin/mrc-state","args":["invoke"]},"database_path":"/state.sqlite","timeout_seconds":3});
  let remote:api::RuntimeDefinition=serde_json::from_value(value.clone()).unwrap();
  assert!(validate_recording(&remote,false,"run").is_ok());
  assert!(validate_recording(&remote,true,"consolidate").is_ok());
  assert!(validate_recording(&remote,true,"run").is_err());
  assert!(validate_recording(&remote,true,"recover").is_err());
  value["run_endpoint"].as_object_mut().unwrap().remove("ssh");
  let local:api::RuntimeDefinition=serde_json::from_value(value).unwrap();
  assert!(validate_recording(&local,true,"recover").is_ok());
  assert!(validate_recording(&local,true,"run").is_err(),"scoped recording still requires Context");
 }
}

/// Shared by resume and abandon; State remains the sole owner of interaction settlement.
async fn recover_previous(submission:&mut run::SubmissionOrigin,scope_id:Option<&str>,runtime:&api::RuntimeDefinition,targets:&[protocol::output::Target],trace:protocol::TraceId,id:Option<&str>,cancel:&CancellationToken,retention:&mrc_invocation::observation::RetentionSelection)->Result<(),Failure>{
 if let (Some(previous),Some(scope_id),Some(recording))=(submission.previous_trace_id,scope_id,runtime.recording.as_ref()) {
  let recovered:mrc_wire_session::state::RecoveryResult=call(&recording.state_endpoint,"mrc-state",envelope(targets,trace,id,"interaction_recover",json!({"trace_id":previous,"scope_id":scope_id}),json!({"database_path":recording.database_path,"busy_timeout_ms":recording.busy_timeout_ms})),mrc_wire_session::state::MAX_RESPONSE,recording.timeout_seconds,runtime.launch_cwd.as_deref(),cancel,retention).await?;
  if recovered.trace_id!=previous || recovered.scope_id!=scope_id {return Err(Failure::new("dependency_error"));}
  submission.previous_interaction_id=recovered.interaction_id;
 }
 Ok(())
}
