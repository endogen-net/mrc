//! CLI-owned composition over public Goal, Host, Submit and State interfaces.
//! This module owns UI selection/handoff; it does not implement their domain work.
use super::*;
use protocol::{interfaces::cli as wire,validation::Validate};
use serde_json::Value;
pub(super) struct ShellJob {
 goals:Goals, goal:goal::Goal, command:goal::ShellCommand,
 profile:protocol::interfaces::setup::Profile, setup_config:Value,
}
impl ShellJob {
 pub(super) async fn prepare(options:&Options,goals:&Goals,goal:goal::Goal,name:Option<&str>,key:Option<&str>)->Result<Self,Failure>{
  let command=match (name,key) {
   (Some(name),None)=>goal.commands.iter().find(|c|c.name==name)
      .ok_or_else(||Failure::new("not_found",false).context("command",name))?,
   (None,Some(key))=>mrc_cli::config::bound_goal_command(&goal.commands,key)
      .map_err(|reason|Failure::new("conflict",false).context("reason",reason))?,
   _=>return Err(Failure::new("input_invalid",false)),
  }.clone();
  let directory=options.runtime_directory.as_deref().ok_or_else(fail)?;
  let setup_config=options.setup_config();
  let profile=mrc_cli::state_commands::profile_configured(directory,&goal,
      &options.entry().auth().map_err(|e|fail().native(e))?,&setup_config).await?;
  Ok(Self{goals:goals.clone(),goal,command,profile,setup_config})
 }
 pub(super) async fn run(self,cancel:&tokio_util::sync::CancellationToken)->Result<Value,Failure>{
  mrc_cli::goal_commands::execute(&self.goals,&self.goal,&self.command,self.profile,&self.setup_config,cancel).await
 }
}

pub(super) fn scratch_target(options:&Options, goal:&goal::Goal) -> mrc_cli::scratch::Target {
    mrc_cli::scratch::Target {
        host:options.host.clone(), session:goal.resources.session_id.clone(), goal:goal.id.clone(),
        gate:options.entry().resource_path("gate.socket_path").map_err(|e|fail().native(e)),
    }
}

pub struct Context<'a> {
 pub options:&'a Options,pub goals:&'a Goals,pub preferences:&'a mrc_cli::config::Preferences,
 pub presentation:&'a presentation::Options,pub current:&'a mut CurrentGoal,
 pub previous_goal:&'a mut Option<String>,pub ui:&'a mut mrc_cli::capabilities::Session,
 pub picker:&'a mut mrc_cli::picker::Interaction,pub output:&'a mut Console,
 pub catalogue:&'a mut mrc_cli::command_frontend::Catalogue,
 pub connections:&'a mut mrc_cli::connection::Connections,pub registrations_pending:&'a mut bool,
 pub consumer:Option<&'a mrc_cli::capabilities::Consumer>,
 pub transfer:&'a mut Option<mrc_cli::foreground::Transfer>,
}
impl Context<'_> {
 fn selection(&self)->wire::GoalSelection {wire::GoalSelection{goal_id:self.current.goal.id.clone(),session_id:self.current.goal.resources.session_id.clone(),previous_goal_id:self.previous_goal.clone()}}
 pub async fn select(&mut self,target:goal::Goal)->Result<wire::GoalSelection,Failure>{
  if self.ui.detaching() || self.picker.active(){return Err(Failure::new("conflict",false));}
  if !target.active{return Err(Failure::new("conflict",false).context("reason","Goal is inactive"));}
  if target.id==self.current.goal.id && target.resources.session_id==self.current.goal.resources.session_id {
   self.output.goal_commands(&target,true)?;
   self.current.goal=target;
   bind_state_commands(self.options,&self.current.goal,self.catalogue,self.output).await?;
   return Ok(self.selection());
  }
  let (mut next,attachment)=CurrentGoal::open(self.options,self.goals,target,self.presentation.clone(),self.preferences).await?;
  self.output.print_styled(&self.current.transcript.text.stop_styled())?;
  next.investigation_target=self.current.investigation_target.clone();
  self.output.select_history(self.preferences.prompt_history_dir(), &next.goal.id);
  self.output.goal_commands(&next.goal,false)?;
  let previous=std::mem::replace(self.current,next);
  *self.connections=Default::default();*self.registrations_pending=false;
  *self.previous_goal=Some(previous.goal.id.clone());
  previous.viewer.close().await;
  self.catalogue.unbind_live();
  remember_navigation(self.options,&self.current.goal.id,pending_activity(self.current),self.output)?;
  // Selection has changed even if subsequent presentation/discovery fails.
  let followup:Result<(),Failure>=async {
   bind_state_commands(self.options,&self.current.goal,self.catalogue,self.output).await?;
   self.output.goal_switched(&self.current.goal.definition.name)?;
   if !self.current.goal.commands.is_empty(){self.output.print(&format!("{} Goal shell command(s). Type /cmd list.\n",self.current.goal.commands.len()))?;}
   apply_attachment(attachment,self.options,&self.current.goal,&mut self.current.transcript,self.output,&mut self.current.active,&mut self.current.ambiguous,true).await
  }.await;
  followup.map_err(|e|e.context("selected_goal_id",&self.current.goal.id).context("selection_changed",true))?;
  Ok(self.selection())
 }
 fn expected(&self,id:&str)->Result<(),Failure>{
  if self.current.goal.id!=id{return Err(Failure::new("conflict",false).context("reason","UI Goal selection changed"));}Ok(())
 }
 pub async fn apply(&mut self,command:wire::LiveCommand)->Result<Value,Failure>{
  command.validate().map_err(|e|fail().native_error(&e))?;
  use wire::LiveCommand as C;
  if self.options.fixed_goal && matches!(command,C::GoalChoose{}|C::GoalPrevious{}|C::GoalSelect{..}) {return Err(Failure::new("conflict",false).context("reason","This client is attached to a fixed Goal"));}
  if !self.options.environment_switching(self.preferences) && matches!(&command,C::EnvironmentSwitch{..}|C::Spawn{..}|C::WizardOpen{..}) {
   return Err(Failure::new("conflict",false).context("reason","Environment switching is disabled for this client"));
  }
  let result=match command {
   C::GoalSelection{}=>serde_json::to_value(self.selection()),
   C::GoalSelect{goal}=>{let target=self.goals.get(goal).await?;serde_json::to_value(self.select(target).await?)},
   C::GoalPrevious{}=>{
    let id=self.previous_goal.clone().ok_or_else(||Failure::new("not_found",false))?;
    let target=self.goals.get(goal::Selector::Id{id}).await?;serde_json::to_value(self.select(target).await?)
   },
   C::GoalChoose{}=>{
    if self.ui.detaching() || self.picker.active(){return Err(Failure::new("conflict",false));}
    let candidates=self.goals.list().await?;
    let chosen=choose_goal(self.options,self.output,self.current,&candidates,self.ui,self.picker,self.consumer).await
        .map_err(|error|match error{PickerError::Terminal(e)=>e,PickerError::Message(message)=>Failure::new("input_invalid",false).context("reason",message)})?;
    let selected=chosen.is_some();
    if let Some(id)=chosen {let goal=self.goals.get(goal::Selector::Id{id}).await?;self.select(goal).await?;}
    serde_json::to_value(wire::GoalChosen{selected,selection:self.selection()})
   },
   C::QueueAppend{goal_id,queue_id,prompt}=>{
    self.expected(&goal_id)?;
    let directory=self.options.runtime_directory.as_deref().ok_or_else(fail)?;
    let profile=mrc_cli::state_commands::profile_configured(directory,&self.current.goal,&self.options.entry().auth().map_err(|e|fail().native(e))?,&self.options.setup_config()).await?;
    if !profile.runtime.queue{return Err(Failure::new("queue_unconfigured",false));}
    if self.ui.detaching(){return Err(Failure::new("conflict",false));}
    let (id,mut invocation)=compose_submission(self.options,self.goals,self.current,Some(prompt.clone()),self.ui.effort())?;
    invocation.payload["input"]["submission"]["path"]=serde_json::json!("queue");
    let submission=protocol::interfaces::queue::QueuedSubmission{text:prompt,origin_id:None,invocation,queue_id:queue_id.clone(),mailbox:true};
    match client::control(self.options.host()?,id,Command::QueueAppend{submission}).await
        .map_err(|error|error.context("invocation_id",id).context("queue_id",&queue_id))?{
     Reply::Queue{status} if status.queue_id==queue_id=>{},_=>return Err(Failure::new("dependency_error",true).context("invocation_id",id)),
    }
    serde_json::to_value(wire::SubmissionAccepted{invocation_id:id})
   },
   C::Target{name}=>{
    let choices=&self.options.target_choice;
    if choices.is_empty(){return Err(Failure::new("input_invalid",false).context("reason","This client has no investigation targets"));}
    if !name.is_empty(){
     if !choices.contains(&name){return Err(Failure::new("input_invalid",false).context("choices",choices));}
     if self.current.active.is_some() || self.current.transcript.unit_active || !self.current.ambiguous.is_empty(){
      return Err(Failure::new("conflict",false).context("reason","Select a target after the current interaction settles"));
     }
     self.output.set_prompt_label(target_prompt(self.options,Some(&name)).as_deref())?;
     self.current.investigation_target=Some(name);
    }
    Ok(serde_json::json!({"target":self.current.investigation_target,"choices":choices}))
   },
   C::Edit{action}=>{self.output.edit(action,protocol::interfaces::submit::MAX_PROMPT)?;Ok(Value::Null)},
   C::HistoryPrevious{}|C::HistoryNext{}|C::CommandMode{}|C::InsertMode{}|C::ReasoningMode{}=>{
    let action=match command {C::HistoryPrevious{}=>"history_previous",C::HistoryNext{}=>"history_next",C::CommandMode{}=>"command_mode",C::InsertMode{}=>"insert_mode",_=>"reasoning_mode"};
    self.output.editor_action(action,protocol::interfaces::submit::MAX_PROMPT)?;
    Ok(Value::Null)
   },
   C::EnvironmentSwitch{name}=>{
    if self.picker.active() || self.ui.detaching(){return Err(Failure::new("conflict",false));}
    let registry=self.registry()?;
    let name=if let Some(name)=name {Some(name)}else{
     let candidates=mrc_cli::picker::environments(&registry);
     if candidates.is_empty(){self.output.print("No registered environments.\n")?;None}else{
      choose_candidates(self.options,self.output,self.current,candidates,"mrc-environments",self.ui,self.picker,self.consumer).await
       .map_err(|error|match error{PickerError::Terminal(e)=>e,PickerError::Message(message)=>Failure::new("input_invalid",false).context("reason",message)})?
     }
    };
    let requested=match name {Some(name)=>self.handoff(None,&name,false,&registry).await?,None=>false};
    serde_json::to_value(wire::HandoffRequested{handoff_requested:requested})
   },
   C::Spawn{name}=>{
    if self.picker.active() || self.ui.detaching(){return Err(Failure::new("conflict",false));}
    let goal=self.current.goal.clone();
    let registry=self.registry()?;
    serde_json::to_value(wire::HandoffRequested{handoff_requested:self.handoff(Some(goal),&name,true,&registry).await?})
   },
   C::Consolidate{..}|C::SubmitPrompt{..}=>{
    let prompt=match command {C::Consolidate{goal_id}=>{self.expected(&goal_id)?;None},C::SubmitPrompt{text}=>Some(text),_=>unreachable!()};
    if self.ui.detaching() || self.picker.active() || *self.registrations_pending{return Err(Failure::new("conflict",false));}
    use mrc_cli::connection::Service;
    if self.connections.lost(Service::Host)||self.connections.lost(Service::Broker){return Err(Failure::new("control_transport_failed",false));}
    let status=mrc_cli::attachment::discover(self.options.host()?,session_id(&self.current.goal)?).await?;
    if !matches!(status,mrc_cli::attachment::Attachment::Idle) || self.current.active.is_some(){return Err(Failure::new("conflict",false).context("reason","An activity or session unit is active"));}
    let invocation_id=submit(self.options,self.goals,self.current,prompt,self.ui.effort()).await?;
    self.current.active=Some(invocation_id);serde_json::to_value(wire::SubmissionAccepted{invocation_id})
   },
   C::Scratch{goal_id,scope,before}=>{
    self.expected(&goal_id)?;
    return Ok(scratch_target(self.options,&self.current.goal).page(scope,before).await);
   },
   C::Inspect{goal_id,query}=>{
    self.expected(&goal_id)?;
    let explicit=query.split_whitespace().next().is_some_and(|s|matches!(s,"run"|"runs"));
    if !explicit && !self.current.ambiguous.is_empty(){return Err(Failure::new("conflict",false).context("reason","Several activities are attached. Select /inspect run N."));}
    let id=self.current.active.filter(|_|!explicit);
    let live=if let Some(id)=id {match mrc_cli::inspect::position(self.options.host()?,id).await{
     Ok(view)=>view,Err(e)=>serde_json::json!({"invocation_id":id,"unavailable":e.code})
    }}else{Value::Null};
    let directory=self.options.runtime_directory.as_deref().ok_or_else(fail)?;
    let profile=mrc_cli::state_commands::profile_configured(directory,&self.current.goal,&self.options.entry().auth().map_err(|e|fail().native(e))?,&self.options.setup_config()).await?;
    let mut recording=profile.runtime.recording;
    if let Some(source)=&mut recording{
     source.state_endpoint=mrc_cli::goal_commands::client_route(&profile.runtime.run_endpoint,source.state_endpoint.clone())?;
    }
    return mrc_cli::inspect::read(recording,&self.current.goal.definition.scope_id,id,live,&query).await
   },
   C::GoalCommand{goal_id,action,name,key}=>{
    self.expected(&goal_id)?;
    let goal=self.goals.get(goal::Selector::Id{id:goal_id}).await?;
    self.output.goal_commands(&goal,false)?;
    self.current.goal.commands=goal.commands.clone();
    if action=="list"{return Ok(serde_json::json!({"commands":goal.commands}));}
    if action=="show"{
     let name=name.ok_or_else(fail)?;
     let cmd=goal.commands.iter().find(|c|c.name==name).ok_or_else(||Failure::new("not_found",false).context("command",&name))?;
     return Ok(serde_json::json!({"command":cmd}));
    }
    let job=ShellJob::prepare(self.options,self.goals,goal,name.as_deref(),key.as_deref()).await?;
    return job.run(&tokio_util::sync::CancellationToken::new()).await
   },
   C::LastAnswer{goal_id}=>{
    self.expected(&goal_id)?;
    let latest=match self.options.runtime_directory.as_deref(){
     Some(directory)=>mrc_cli::last::read_display(directory,&self.current.goal,&self.options.entry().auth().map_err(|e|fail().native(e))?,&self.options.setup_config()).await?,
     None=>(mrc_cli::last::Last::NoState,None),
    };
    serde_json::to_value(latest.0.into_answer(latest.1))
   },
   C::WizardOpen{goal}=>{
    if self.ui.detaching() || self.picker.active(){return Err(Failure::new("conflict",false));}
    let target=match goal {Some(goal)=>Some(self.goals.get(goal).await?),None=>None};
    let registry=self.registry()?;
    serde_json::to_value(wire::HandoffRequested{handoff_requested:self.handoff(target,"wizard",true,&registry).await?})
   },
   C::PickerOpen{candidates}=>{if self.ui.detaching(){return Err(Failure::new("session_failed",false));}serde_json::to_value(self.picker.open(candidates,self.output)?)},
   C::PickerStatus{picker_id}=>serde_json::to_value(self.picker.status(picker_id)?),
   C::PickerDismiss{picker_id}=>serde_json::to_value(self.picker.dismiss(picker_id)?),
   command=>return self.ui.apply(command,&self.current.transcript.stats,&self.current.transcript.exec_stats),
  };
  Ok(result.expect("owned CLI result"))
 }
 fn registry(&self)->Result<mrc_entry_config::collection::Collection,Failure>{
  let path=self.options.registry_path.as_ref().ok_or_else(fail)?;
  mrc_entry_config::collection::Collection::read(path).map_err(|e|fail().native(e))?.ok_or_else(||fail().context("registry_path",path).context("reason","Environment registry is missing"))
 }
 fn is_current(&self,name:&str,dest:&mrc_entry_config::collection::Destination)->bool{
  self.options.entry_name.as_deref()==Some(name) || self.options.config_path.as_ref().is_some_and(|path|{
   if path==&dest.entry{return true;}
   match (path.canonicalize(),dest.entry.canonicalize()){(Ok(a),Ok(b))=>a==b,_=>false}
  })
 }
 /// Stage a transition, then exit through ordinary detach cleanup. No terminal
 /// suspension, waiting child, or output collection survives this session.
 async fn handoff(&mut self,target_goal:Option<goal::Goal>,target_name:&str,visit:bool,collection:&mrc_entry_config::collection::Collection)->Result<bool,Failure>{
  if !self.output.interactive(){return Err(fail().context("reason","Environment switching requires an interactive terminal"));}
  if visit && std::env::var_os("MRC_VISIT_ACTIVE").is_some(){return Err(Failure::new("conflict",false).context("reason","A temporary visit is already active; detach before starting another"));}
  let dest=collection.get(target_name).map_err(|e|fail().native(e))?;
  if self.is_current(target_name,dest) {self.output.print("Already in the selected environment.\n")?;return Ok(false);}
  let options=self.options;let current=&*self.current;
  let registry=options.registry_path.clone().ok_or_else(fail)?;
  use mrc_cli::attachment::Attachment;
  let (leaving_activity,status)=match mrc_cli::attachment::discover(options.host()?,session_id(&current.goal)?).await {
   Ok(Attachment::Selected{activity,..})=>(Some(activity.invocation_id),"run continues"),
   Ok(Attachment::Idle)=>(None,"idle"),
   Ok(Attachment::Between{..})=>(None,"between activities"),
   Ok(Attachment::Ambiguous{..})=>(None,"multiple activities active"),
   Err(_)=>(None,"source status unavailable"),
  };
  // Preserve only a known run reference; if its answer is already visible do
  // not ask the new client to display it a second time.
  let pending=pending_activity(current).or(leaving_activity.filter(|id|Some(*id)!=current.active || !current.transcript.product_received));
  let reopen=options.reopen(&current.goal.id,pending)?;
  if visit {
   // Preparation precedes detach. Permanent switches have no return dependency.
   reopen.validate().map_err(|error|Failure::new("source_attachment_unavailable",false).context("executable",&reopen.binary).native(error))?;
  }
  let handoff=if visit {
   use protocol::interfaces::handoff::{GoalReference,Handoff,Interface,Origin};
   let mut interfaces=std::collections::BTreeMap::new();
   interfaces.insert("goal".into(),Interface{endpoint:self.goals.endpoint.clone(),config:serde_json::json!({"database_path":self.goals.database})});
   if let Ok(endpoint)=runtime::endpoint("mrc-setup"){interfaces.insert("setup".into(),Interface{endpoint,config:options.setup_config()});}
   let origin=Origin{
    version:1,
    goal:target_goal.as_ref().map(|g|GoalReference{session_id:g.resources.session_id.clone(),id:g.id.clone(),name:g.definition.name.clone(),runtime:g.definition.runtime_ref.clone(),scope_id:g.definition.scope_id.clone(),account:g.definition.account.clone()}),
    activity_id:target_goal.as_ref().filter(|g|g.id==current.goal.id).and(leaving_activity),
    host_socket:options.host.as_ref().map(|p|p.display().to_string()),broker_socket:options.broker.as_ref().map(|p|p.display().to_string()),
    interfaces,runtime_directory:options.runtime_directory.as_ref().map(|p|p.display().to_string()).unwrap_or_default(),error_socket:None,
   };
   origin.validate().map_err(|e|fail().native_error(&e))?;
   let tools=options.wizard_tools(self.preferences);
   if tools.is_some_and(|p|!p.is_absolute()){return Err(fail().context("reason","Source tools configuration must be absolute"));}
   let payload=serde_json::to_value(Handoff{entry_name:options.entry_name.clone(),entry_path:reopen.entry.clone(),tools_config:tools.map(ToOwned::to_owned),origin}).map_err(|e|fail().native_error(&e))?;
   if serde_json::to_vec(&payload).map_err(|e|fail().native_error(&e))?.len()>protocol::interfaces::handoff::MAX_CONTEXT{return Err(fail().context("reason","Source handoff exceeds 64 KiB"));}
   Some(payload)
  }else{None};
  remember_navigation(options,&current.goal.id,pending,self.output)?;
  let source=options.entry_name.as_deref().unwrap_or("current environment");
  let destination=mrc_cli::input::safe(target_name);
  let suffix=if visit {" Ctrl+D in the destination returns to this attachment."}else{""};
  self.output.print(&format!("Leaving {} ({status}). Opening {destination}.{suffix}\n",mrc_cli::input::safe(source)))?;
  *self.transfer=Some(mrc_cli::foreground::Transfer{registry,name:target_name.to_owned(),destination:dest.clone(),reopen,handoff});
  self.ui.detach();
  Ok(true)
 }
}
