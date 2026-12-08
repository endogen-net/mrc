//! Native-scrollback transcript. No alternate screen or frontend execution engine.
use clap::{Parser,Subcommand};
mod session_commands;
use mrc_cli::{client::{self,Viewer},failure::Failure,goals::Goals,runtime};
use protocol::{TraceId,interfaces::{host::{Command,Reply},goal,run,consolidate},output::{Kind,Record}};
use std::path::PathBuf;
use mrc_cli::terminal::{Console,Input,PickerError};
use tokio::io::{AsyncReadExt,BufReader};
#[derive(Clone, Copy, clap::ValueEnum)]
enum ThemeName { TokyoNights, TokyoNightsBright, CherryBlossom, WitchHazel, SilverAsh }

#[derive(Parser)]
#[command(name="mrc-cli",about="Goal prompts, steering and live output in a terminal transcript")]
struct Options {
 // Capture once, before a long-lived session can outlive an atomic installation.
 // A late current_exe lookup on Linux may instead name an unlinked inode.
 #[arg(skip = std::env::current_exe())] executable:std::io::Result<PathBuf>,
 #[arg(skip)] terminal_attachment:std::sync::RwLock<Option<protocol::interfaces::cli::TerminalAttachment>>,
 /// Use this instance entry directly, bypassing named launcher selection.
 #[arg(long="environment-config", alias="config-path",global=true)] config_path:Option<PathBuf>,
 /// Select a named environment from the effective registry.
 #[arg(long,global=true,conflicts_with="config_path")] runtime_name:Option<String>,
 /// Select the environment registry and global CLI map directory.
 #[arg(long,visible_alias="environment-register",global=true)] registry_path:Option<PathBuf>,
 #[arg(skip)] entry_name:Option<String>,
 #[arg(skip)] entry:Option<mrc_entry_config::Entry>,
 #[arg(long,global=true)] host:Option<PathBuf>,
 #[arg(long,global=true)] broker:Option<PathBuf>,
 #[arg(long,global=true)] runtime_directory:Option<PathBuf>,
 #[arg(long,global=true,default_value="mrc-goal")] goal_binary:String,
 #[arg(long,global=true,default_value="")] goal_database:String,
 /// Stable receiver name. Use a distinct name for each independently scoped console.
 #[arg(long,global=true,default_value="cli")] receiver:String,
 #[arg(long,global=true)] diagnostics:bool,
 /// Optional introductory line supplied by the launching application.
 #[arg(long,global=true)] session_banner:Option<String>,
 /// Base palette for the transcript, before personal style overrides.
 #[arg(long,global=true,value_enum,default_value="tokyo-nights")] theme:ThemeName,
 /// Read theme.yaml and formatting.yaml here. Invalid shared styles use the built-in appearance.
 #[arg(long,global=true)] shared_presentation_directory:Option<PathBuf>,
 /// Keep this foreground client attached to its initial Goal.
 #[arg(long,global=true)] fixed_goal:bool,
 /// Require this Goal revision at attach and carry the attached revision into each submission.
 #[arg(long,global=true,requires="fixed_goal",value_parser=clap::value_parser!(i64).range(0..))]
 expected_goal_revision:Option<i64>,
 /// Label for the terminal input prompt.
 #[arg(long,global=true)] prompt_label:Option<String>,
 /// Investigation targets supplied by the launcher, in order. The first is the session default.
 #[arg(long,global=true,value_parser=parse_target)] target_choice:Vec<String>,
 /// JSON schema name in the user schemas directory, or a schema file path.
 #[arg(long,global=true)] output_schema:Option<String>,
 /// Explicit management configuration for Wizard; overrides the saved preference.
 #[arg(long,global=true)] wizard_tools_config:Option<PathBuf>,
 /// Explicit already allocated Mailbox consumer binding for this UI's observations.
 #[arg(long,global=true)] live_binding:Option<PathBuf>,
 /// Disable terminal environment switching for this launched environment.
 #[arg(long,global=true)] no_environment_switching:bool,
 /// Private return attachment: exact stable ID, never a name lookup.
 #[arg(long,hide=true)] resume_goal_id:Option<String>,
 #[arg(long,hide=true,requires="resume_goal_id")] resume_activity:Option<String>,
 #[arg(skip)] resume_trace:Option<TraceId>,
 #[command(subcommand)] command:Option<Operation>,
 #[arg(skip)] installation:Option<protocol::interfaces::installation::Installation>,
}
fn parse_target(value:&str)->Result<String,String>{
 if value.is_empty() || value.len()>64 || !value.bytes().all(|b|b.is_ascii_alphanumeric() || b==b'-'){return Err("Use a target name of 1–64 ASCII letters, digits or hyphens".into());}
 Ok(value.to_owned())
}
fn target_prompt(options:&Options,target:Option<&str>)->Option<String>{
 let Some(target)=target else{return options.prompt_label.clone()};
 let label=options.prompt_label.as_deref().unwrap_or("").trim_end_matches('>').trim_end();
 Some(format!("{label} target:{target} >").trim_start().to_owned())
}
impl Options {
 fn executable(&self)->Result<&std::path::Path,Failure>{
  self.executable.as_deref().map_err(|error|Failure::new("source_executable_unavailable",false).native_error(error))
 }
 fn wizard_tools<'a>(&'a self,prefs:&'a mrc_cli::config::Preferences)->Option<&'a std::path::Path>{
  self.wizard_tools_config.as_deref().or(prefs.wizard_tools_config.as_deref())

 }
 fn environment_switching(&self,prefs:&mrc_cli::config::Preferences)->bool {
  !self.no_environment_switching && prefs.environment_switching
 }
 /// Reopen the concrete source, not the registry default or a name that can be rebound.
 fn reopen(&self,goal_id:&str,pending:Option<TraceId>)->Result<mrc_cli::foreground::Reopen,Failure>{
  use std::ffi::OsString;
  let mut args:Vec<OsString>=vec!["--resume-goal-id".into(),goal_id.into()];
  macro_rules! pair {($flag:expr,$value:expr)=>{{args.push($flag.into());args.push(($value).into());}};}
  if let Some(id)=pending {pair!("--resume-activity",id.to_string());}
  if let Some(path)=&self.host {pair!("--host",path.as_os_str());}
  if let Some(path)=&self.broker {pair!("--broker",path.as_os_str());}
  if let Some(path)=&self.runtime_directory {pair!("--runtime-directory",path.as_os_str());}
  pair!("--goal-binary",self.goal_binary.as_str());pair!("--goal-database",self.goal_database.as_str());
  pair!("--receiver",self.receiver.as_str());
  pair!("--theme",match self.theme {ThemeName::TokyoNights=>"tokyo-nights",ThemeName::TokyoNightsBright=>"tokyo-nights-bright",ThemeName::CherryBlossom=>"cherry-blossom",ThemeName::WitchHazel=>"witch-hazel",ThemeName::SilverAsh=>"silver-ash"});
  if self.diagnostics {args.push("--diagnostics".into());}
  if self.fixed_goal {args.push("--fixed-goal".into());}
  if let Some(revision)=self.expected_goal_revision {pair!("--expected-goal-revision",revision.to_string());}
  if let Some(path)=&self.shared_presentation_directory {pair!("--shared-presentation-directory",path.as_os_str());}
  if let Some(label)=&self.prompt_label {pair!("--prompt-label",label.as_str());}
  for name in &self.target_choice {pair!("--target-choice",name.as_str());}
  if let Some(schema)=&self.output_schema {pair!("--output-schema",schema.as_str());}
  if let Some(path)=&self.wizard_tools_config {pair!("--wizard-tools-config",path.as_os_str());}
  // An external live mailbox belongs to the old UI instance and is closed on detach.
  Ok(mrc_cli::foreground::Reopen{binary:self.executable()?.to_owned(),args,entry:self.config_path.clone().ok_or_else(fail)?,name:self.entry_name.clone()})
 }
 fn navigation_path(&self) -> std::io::Result<PathBuf> {
  mrc_cli::navigation::path(self.entry(),self.config_path.as_deref().expect("loaded environment entry path"))
 }
 fn entry(&self)->&mrc_entry_config::Entry { self.entry.as_ref().expect("loaded instance entry") }
 fn setup_config(&self)->serde_json::Value {
  serde_json::json!({"runtime_directory": self.runtime_directory, "tool_directory":self.entry().paths.tool_profile_dir.clone(),"resources":self.entry().resources,"environment":self.entry_name,
   "builtin": {"host":self.host,"broker":self.broker,"goal_database": self.goal_database,"runtime_directory":self.runtime_directory}})
 }

 fn host(&self)->Result<&std::path::Path,Failure>{self.host.as_deref().ok_or_else(fail)}
}
#[derive(Subcommand)]
enum Operation {
 /// Create the ordinary instance entry if absent. Existing files are preserved.
 InitConfig,
 /// List registered environments without contacting services.
 Environments,
 /// Print effective layered key bindings without contacting services.
 Keybindings { #[arg(long)] json:bool },
 /// Describe CLI-owned independent and supported live observation contracts.
 Describe { #[arg(long,required=true)] json:bool },
 /// One structured CLI-owned query on stdin; no Host or Goal service required.
 Invoke,
 /// Connect directly to the standalone wizard, without Host or Goal resolution.
 Wizard { #[arg(long)] binary:Option<PathBuf> },
 /// Commission a service-owned output exposure before registering/presenting it.
 Expose{target_id:String,export_id:String,config:PathBuf},
 /// Select a goal, attach live output and enter the prompt loop.
 #[command(alias="attach")] Start{goal:String},
 /// Submit one prompt and wait for its activity to settle.
 Ask{goal:String,#[arg(last=true)] prompt:Vec<String>},
 /// Add explicit steering to an admitted activity; no new run is started.
 Steer{activity:String,#[arg(last=true)] text:Vec<String>},
 Cancel{activity:String},
}
fn fail()->Failure{Failure::new("input_invalid",false)}
// Only rendered Turn usage is deferred, not stream reading or error handling.
// Scope the buffer to the selected activity; never carry it to its successor.
#[derive(Default)]
struct DeferredTurnStats {trace:Option<TraceId>,completed_through:usize,entries:Vec<(String,mrc_cli::progress::Fields)>,bytes:usize,omitted:usize}
impl DeferredTurnStats {
 fn select(&mut self,trace:TraceId){
  if self.trace!=Some(trace){*self=Self{trace:Some(trace),..Default::default()};}
 }
 fn push(&mut self,trace:TraceId,component:&str,fields:mrc_cli::progress::Fields){
  self.select(trace);
  let bytes=component.len()+fields.plain().len()+std::mem::size_of_val(&fields);
  if self.bytes.saturating_add(bytes)>64*1024{self.omitted=self.omitted.saturating_add(1);return;}
  self.bytes+=bytes;self.entries.push((component.into(),fields));
 }
 fn flush(&mut self,output:&mut Console,trace:Option<TraceId>)->Result<(),Failure>{
  let pending=std::mem::take(self);
  if pending.trace!=trace{return Ok(());}
  self.trace=pending.trace;self.completed_through=pending.completed_through;
  for (component,fields) in pending.entries {output.print_progress(&component,&fields)?;}
  if pending.omitted>0 {output.print(&format!("{} additional Turn statistics omitted from this bounded live display.\n",pending.omitted))?;}
  Ok(())
 }
}
struct Transcript {deferred_turn_stats:DeferredTurnStats,unit_active:bool,exec_stats:mrc_cli::exec_stats::ExecStats,execution_sizes:bool,progress:mrc_cli::progress::Progress,reattached:bool,carry:Option<run::CarryForward>,selected:Option<TraceId>,product_received:bool,settled_received:bool,diagnostics:bool,stats:mrc_cli::stats::Stats,text:mrc_cli::text::Text}
impl Transcript {
 fn turn_stats_boundary(&mut self,output:&mut Console,record:&Record)->Result<(),Failure>{
  if record.component!="mrc-run" || record.kind!=Kind::Data || record.surface!="progress" {return Ok(());}
  let event=&record.values[""]["event_data"];
  let Some(turn)=event["turn"].as_u64().and_then(|n|usize::try_from(n).ok()).filter(|n|*n>0) else{return Ok(());};
  let through=match event["event"].as_str(){
   Some("tool_batch"|"tool_started"|"tool_completed")=>turn,
   Some("model_started")=>turn-1,
   _=>return Ok(()),
  };
  self.deferred_turn_stats.completed_through=self.deferred_turn_stats.completed_through.max(through);
  // Progress and text have independent delivery. A delayed older boundary must
  // not release statistics in the middle of a newer streamed/gapped answer.
  if !self.text.has_pending_answer(record.trace_id,self.deferred_turn_stats.completed_through)
   && (!self.deferred_turn_stats.entries.is_empty() || self.deferred_turn_stats.omitted>0) {
   output.print_styled(&self.text.close_styled())?;output.print("\n")?;
   self.deferred_turn_stats.flush(output,Some(record.trace_id))?;
  }
  Ok(())
 }
 fn finish_answer(&mut self,output:&mut Console,trace:TraceId,texts:&[String],complete:bool)->Result<(),Failure>{
  output.print_styled(&self.text.finish_styled(trace,texts,complete))?;
  self.product_received=true;
  self.deferred_turn_stats.flush(output,Some(trace))
 }
 fn interrupt_answer(&mut self,output:&mut Console,trace:TraceId)->Result<(),Failure>{
  output.print_styled(&self.text.interrupted_styled(trace))?;
  // Structured suspension deliberately preserves parser state; interruption
  // must also establish a physical line boundary before native diagnostics.
  output.print("\n")?;
  self.deferred_turn_stats.flush(output,Some(trace))
 }
 fn stop_answer(&mut self,output:&mut Console)->Result<(),Failure>{
  output.print_styled(&self.text.stop_styled())?;
  if !self.deferred_turn_stats.entries.is_empty() || self.deferred_turn_stats.omitted>0 {output.print("\n")?;}
  self.deferred_turn_stats.flush(output,self.selected)
 }
 fn progress_entries(&mut self,record:&Record)->Vec<mrc_cli::progress::Entry>{
  // Background Flow facts belong to the Session, not the selected model Run.
  if record.component=="mrc-flow" && record.surface=="progress" {
   return mrc_cli::progress::flow_progress(record).into_iter().collect();
  }
  if self.selected!=Some(record.trace_id)||self.settled_received{return vec![];}
  self.progress.record(record)
 }
 fn record(&mut self,output:&mut Console,record:Record)->Result<(),Failure>{
  self.stats.record(&record);
  self.exec_stats.record(&record);
  let Some(payload)=record.values.get("") else{return Ok(())};
  if record.component=="mrcd" && record.surface=="queue.stop" {
   let event:protocol::interfaces::host::QueueStopEvent=serde_json::from_value(payload.clone()).map_err(|_|fail())?;
   output.print(&mrc_cli::queue::stop_diagnostic(&event))?;
   return Ok(());
  }
  if protocol::interfaces::tool_inform::is_note(&record) {
   if self.selected==Some(record.trace_id) && !self.settled_received
    && let Some(message)=protocol::interfaces::tool_inform::message(payload) {
    output.print_styled(&self.text.close_styled())?;
    output.print_entry(presentation::model::Origin::Assistant,presentation::model::Purpose::ModelNote,"[model note]",message)?;
   }
   return Ok(());
  }
  if self.selected!=Some(record.trace_id) {
   if matches!(record.kind,Kind::Error|Kind::Warning) {
    output.print_diagnostic(&format!("{} [{}]",record.component,record.trace_id),&mrc_cli::progress::problem(payload),
     if record.kind==Kind::Error {presentation::model::Purpose::Error}else{presentation::model::Purpose::Warning})?;
   } else if record.kind==Kind::Diagnostic && self.diagnostics {
    output.print(&format!("[{}] {}: {}\n",record.trace_id,record.component,payload))?;
   }
   return Ok(());
  }
  self.deferred_turn_stats.select(record.trace_id);
  if !self.product_received && !self.settled_received {self.turn_stats_boundary(output,&record)?;}
  if record.component=="mrc-run"
   && record.kind==Kind::Lifecycle && record.surface=="interaction.admitted" {
   let admitted:run::InteractionAdmitted=serde_json::from_value(payload.clone()).map_err(|_|fail())?;
   self.text.admit_output_format(admitted.output_format,!self.reattached);
  }
  let diagnostic_component=self.progress.diagnostic_component(&record);
  {
   for entry in self.progress_entries(&record) {
    if !self.execution_sizes && matches!(entry,mrc_cli::progress::Entry::Sizes(_)) {continue;}
    if record.component=="mrc-turn" && record.surface=="turn.stats" && !self.product_received && !self.settled_received
     && self.text.has_pending_answer(record.trace_id,self.deferred_turn_stats.completed_through) {
     if let mrc_cli::progress::Entry::Status(fields)=entry {
      self.deferred_turn_stats.push(record.trace_id,&diagnostic_component,fields);
      continue;
     }
    }
    output.print_styled(&self.text.close_styled())?;
    // A native boundary can release a structured intermediate answer before
    // its usage arrives. Suspension alone need not emit a physical newline.
    if record.component=="mrc-turn" && record.surface=="turn.stats"
     && self.text.has_pending_answer(record.trace_id,0) {output.print("\n")?;}
    use mrc_cli::progress::Entry;
    use presentation::model::{Origin,Purpose};
    match entry {
     Entry::Flow{marker,purpose,details}=>{output.print_entry(Origin::System,purpose,&marker,"")?;output.print_progress(&diagnostic_component,&details)?;},
     Entry::ProviderWait(marker)=>output.print_entry(Origin::System,Purpose::Warning,&marker,"")?,
     Entry::Sizes(sizes)=>output.print_sizes(&diagnostic_component,&sizes)?,
     Entry::Status(fields)=>output.print_progress(&diagnostic_component,&fields)?,
     Entry::Confirmation(fields)=>output.print_confirmation(&diagnostic_component,&fields)?,
     Entry::Problem(fields)=>output.print_diagnostic(&diagnostic_component,&fields,Purpose::Warning)?,
     Entry::CommandResult(fields)=>output.print_diagnostic(&diagnostic_component,&fields,Purpose::Result)?,
     Entry::Turn(number)=>{
      let marker=number.map(|n|format!("<starting turn {n}>")).unwrap_or_else(||"<starting turn>".into());
      output.print_entry(Origin::System,Purpose::Status,&marker,"")?;
     },
     Entry::Steering(text)=>output.print_entry(Origin::User,Purpose::Message,"[steering]",&text)?,
     Entry::User(prompt)=>output.print_entry(Origin::User,Purpose::Message,"[user]",&prompt)?,
    }
   }
  }
  // Never fall back to raw protocol JSON for Flow facts, including malformed or
  // projected records. They cannot settle or otherwise modify the selected Run.
  if record.component=="mrc-flow" && record.surface=="progress" {return Ok(());}
  // Only the selected Run's settlement can close this turn. Host inspection
  // may already have finished it before a delayed lifecycle record arrives.
  // Repeated deliveries and other activities must not print another marker.
  if record.kind==Kind::Lifecycle && (record.component!="mrc-run"
   || payload["event"]!="settled" || self.selected!=Some(record.trace_id)
   || self.settled_received) {return Ok(());}
  if record.component=="mrc-run" && matches!(record.kind,Kind::Text|Kind::Result) && self.selected!=Some(record.trace_id) {return Ok(());}
  let prefix=format!("[{}]",record.trace_id);
  match record.kind {
   Kind::Result if record.component=="mrc-consolidate"=>{
    let product:consolidate::Product=serde_json::from_value(payload.clone()).map_err(|_|Failure::new("dependency_error",true))?;
    protocol::validation::Validate::validate(&product).map_err(|_|Failure::new("dependency_error",true))?;
    if product.trace_id!=record.trace_id{return Err(fail());}
    output.print_progress(&diagnostic_component,&mrc_cli::progress::consolidation(
     product.result.understanding.revision,product.result.understanding.coverage.through_ordinal.0))?;
    if self.selected==Some(record.trace_id){self.product_received=true;self.carry=None;}
   },
   Kind::Result if record.component=="mrc-run"=>{
    let product:run::Product=serde_json::from_value(payload.clone()).map_err(|_|Failure::new("dependency_error",true))?;
    protocol::validation::Validate::validate(&product).map_err(|_|Failure::new("dependency_error",true))?;
    if product.trace_id!=record.trace_id{return Err(fail());}
    if let run::ResponseResult::Complete(result)=product.result {
     self.text.set_output_format(result.output_format);
     if !self.product_received {
      // A recovered attachment has no prefix for any intermediate drafts.
      // Only the final text is the terminal answer, just as in State replay.
      let texts=if self.reattached {result.texts.last().map(std::slice::from_ref).unwrap_or(&[])}else{&result.texts};
      self.finish_answer(output,record.trace_id,texts,result.result_complete)?;
     }
     if self.selected==Some(record.trace_id){self.carry=result.carry_forward;}
    } else {self.interrupt_answer(output,record.trace_id)?;}
    if self.selected==Some(record.trace_id){self.product_received=true;}
   },
   Kind::Error|Kind::Warning=>{
    output.print_styled(&self.text.close_styled())?;
    output.print_diagnostic(&diagnostic_component,&mrc_cli::progress::problem(payload),
     if record.kind==Kind::Error {presentation::model::Purpose::Error}else{presentation::model::Purpose::Warning})?;
   },
   Kind::Lifecycle=>{
    let status=payload["status"].as_str().unwrap_or("settled");
    if status!="completed" {
     self.interrupt_answer(output,record.trace_id)?;
    } else {
     output.print_styled(&self.text.close_styled())?;
    }
    let (marker,purpose)=mrc_cli::progress::settlement(status,payload["elapsed_ms"].as_u64(),payload["uncertain"]==true);
    output.print_entry(presentation::model::Origin::System,purpose,&marker,"")?;
    self.settled_received=true;
   },
   Kind::Diagnostic if self.diagnostics=>{output.print_styled(&self.text.close_styled())?;output.print(&format!("{prefix} {}: {}\n",record.component,payload))?;},
   Kind::Text if record.component=="mrc-run" && !self.product_received && !self.settled_received=>{output.print_styled(&self.text.record_styled(record.trace_id,payload)?)?;},_=>{}
  }Ok(())
 }
}
fn compose_submission(options:&Options,goals:&Goals,current:&CurrentGoal,prompt:Option<String>,effort:Option<protocol::interfaces::turn::Effort>)->Result<(TraceId,protocol::interfaces::host::Invocation),Failure>{
 let CurrentGoal{goal,transcript,..}=current;
 if prompt.as_ref().is_some_and(|p|p.trim().is_empty()||p.len()>protocol::interfaces::submit::MAX_PROMPT){return Err(fail());}
 let consolidating=prompt.is_none();
 let submission=match &prompt {
  Some(prompt)=>runtime::Submission::Run{prompt:prompt.clone(),carry_forward:transcript.carry.clone()},
  None=>runtime::Submission::Consolidate,
 };
 let id=client::trace();
 let output_format=if consolidating{None}else{options.output_schema.as_deref().map(|selection|
  mrc_cli::output_format::load(selection,Some(&options.entry().paths.config))
   .map_err(|error|{fail().native_error(&error)})
 ).transpose()?};
 let overrides=protocol::interfaces::submit::Overrides{terminal_attachment:options.terminal_attachment.read().expect("terminal attachment").clone(),effort,output_format,investigation_target:current.investigation_target.clone(),..Default::default()};
 let invocation=runtime::submission_with_revision(goals,options.runtime_directory.as_deref().ok_or_else(fail)?,goal,options.expected_goal_revision.map(|_|goal.revision),submission,id,options.broker.as_deref().ok_or_else(fail)?,overrides,&options.entry().auth().map_err(|e|fail().native(e))?,options.setup_config())?;
 Ok((id,invocation))
}
async fn submit(options:&Options,goals:&Goals,current:&mut CurrentGoal,prompt:Option<String>,effort:Option<protocol::interfaces::turn::Effort>)->Result<TraceId,Failure>{
 let (id,invocation)=compose_submission(options,goals,current,prompt.clone(),effort)?;
 let CurrentGoal{goal,transcript,viewer,..}=current;
 let reply=viewer.submit(id,invocation,session_id(goal)?.to_owned(),prompt.is_some()).await
  .map_err(|error|error.context("invocation_id",id).context("goal_id",&goal.id))?;
 if !matches!(reply,Reply::Submitted{invocation_id} if invocation_id==id){return Err(Failure::new("dependency_error",true).context("invocation_id",id).context("goal_id",&goal.id));}
 transcript.deferred_turn_stats=Default::default();
 transcript.reattached=false;transcript.selected=Some(id);transcript.stats.select(id);transcript.exec_stats.select(id,false);transcript.product_received=false;transcript.settled_received=false;if prompt.is_some(){transcript.carry=None;}
 transcript.text.set_schema(None);transcript.text.defer_answer(true);

 if prompt.is_some() {transcript.progress=Default::default();}
 Ok(id)
}
fn save_exec_stats(goal:&goal::Goal,transcript:&Transcript,output:&mut Console,path:Option<&std::path::Path>)->Result<(),Failure>{
     if let Some(path)=path {
      if let Err(error)=mrc_cli::exec_stats::store::save(&path,&goal.id,&transcript.exec_stats) {
       output.print(&format!("Could not save shell statistics: {}.\n",mrc_cli::input::safe(&error.to_string())))?;
      }
     } else {output.print("Could not save shell statistics: no user state directory.\n")?;}
 Ok(())
}
// Reconcile lifecycle through Host, not by guessing ownership from output.
async fn recover(options:&Options,goal:&goal::Goal,transcript:&mut Transcript,output:&mut Console,active:&mut Option<TraceId>,ambiguous:&mut Vec<TraceId>)->Result<(),Failure>{
 apply_attachment(mrc_cli::attachment::discover(options.host()?,session_id(goal)?).await?,options,goal,transcript,output,active,ambiguous,false).await
}
async fn apply_attachment(attachment:mrc_cli::attachment::Attachment,options:&Options,goal:&goal::Goal,transcript:&mut Transcript,output:&mut Console,active:&mut Option<TraceId>,ambiguous:&mut Vec<TraceId>,initial:bool)->Result<(),Failure>{
 match attachment {
  mrc_cli::attachment::Attachment::Idle=>{ambiguous.clear();transcript.unit_active=false;},
  mrc_cli::attachment::Attachment::Between{..}=>{ambiguous.clear();transcript.unit_active=true;},
  mrc_cli::attachment::Attachment::Ambiguous{invocation_ids}=>{
   if *ambiguous!=invocation_ids {
    output.print("Several activities are live. New submissions are blocked until ownership is unambiguous; use the separate steer/cancel commands with an activity ID.\n")?;
   }
   *ambiguous=invocation_ids;
  },
  mrc_cli::attachment::Attachment::Selected{activity,accepts_steering}=>{
   transcript.unit_active=true;
   let id=activity.invocation_id;
   let deferred=true; // An attachment may begin in the middle of an answer.
   *active=Some(id);ambiguous.clear();
   transcript.progress=Default::default();if initial{transcript.progress.attached(false);}transcript.selected=Some(id);transcript.stats.select(id);transcript.exec_stats.select(id,true);transcript.reattached=initial;
   transcript.deferred_turn_stats=Default::default();
   transcript.product_received=false;transcript.settled_received=false;transcript.carry=None;
   // The authoritative format arrives from Run or State, never viewer preferences.
   transcript.text.set_schema(None);transcript.text.defer_answer(deferred);
   if initial {output.print_entry(presentation::model::Origin::System,presentation::model::Purpose::Status,"<ongoing run>",if accepts_steering{"Attached. Type a prompt to steer, or use /cancel."}else{"Attached. Interaction is finishing; /cancel is available."})?;}
   if initial {
   let prompt=match options.runtime_directory.as_deref() {
    Some(directory)=>mrc_cli::last::running_prompt(directory,goal,id,&options.entry().auth().map_err(|e|fail().native(e))?,&options.setup_config()).await,
    None=>Ok(None),
   };
   match prompt {
    Ok(Some(prompt))=>{
     output.print_entry(presentation::model::Origin::User,presentation::model::Purpose::Message,"[user]",&prompt)?;transcript.progress.attached(true);
     output.print("Answer in progress; the complete answer will be formatted when the run settles.\n")?;
    },
    Ok(None)=>output.print("Original prompt unavailable: no State history or no matching input for this run.\n")?,
    Err(error)=>output.print(&format!("Could not recover the original prompt from State: {}.\n",error.code))?,
   }
   }
  },
 }
 Ok(())
}
async fn steer(path:&std::path::Path,id:TraceId,text:String)->Result<(),Failure>{
 send_control(path,id,protocol::interfaces::run::RuntimeControl::Steering{text}).await
}
async fn send_control(path:&std::path::Path,id:TraceId,command:protocol::interfaces::run::RuntimeControl)->Result<(),Failure>{
 let commands=mrc_cli::live::Commands::discover_host(path,id).await?;
 let mut payload=serde_json::to_value(command).map_err(|_|fail())?;
 let operation=payload.as_object_mut().ok_or_else(fail)?.remove("type").and_then(|v|v.as_str().map(str::to_owned)).ok_or_else(fail)?;
 commands.call_consuming(&operation,payload,client::trace()).await.map(|_|())
}

/// UI selection state is replaced together. Editor, history, preferences and
/// submission overrides belong to the CLI session and survive a goal switch.
fn session_id(goal:&goal::Goal)->Result<&str,Failure>{
 goal.resources.session_id.as_deref().ok_or_else(||Failure::new("input_invalid",false).context("missing","session_id"))
}
struct CurrentGoal {
 investigation_target:Option<String>,
 exec_stats_path:Option<std::path::PathBuf>,
 seen_activities:std::collections::VecDeque<TraceId>,
 goal:goal::Goal, viewer:Viewer, transcript:Transcript,
 active:Option<TraceId>, ambiguous:Vec<TraceId>,
 completion:Option<tokio::time::Instant>, exit:i32, cancelled:bool, uncertain_exit:bool,
}
impl CurrentGoal {
 // Both live settlement and Host reconciliation recover through this boundary.
 async fn recover_answer(&mut self,options:&Options,output:&mut Console)->Result<(),Failure>{
  // Discover a matching recorded answer; completion does not imply one exists.
  if !self.transcript.product_received && let Some(id)=self.transcript.selected {
   let answer=match options.runtime_directory.as_deref() {
    Some(directory)=>mrc_cli::last::read_for_run_display(directory,&self.goal,id,&options.entry().auth().map_err(|e|fail().native(e))?,&options.setup_config()).await,
    None=>Ok((mrc_cli::last::Last::NoState,None)),
   };
   match answer {
    Ok((mrc_cli::last::Last::Answer(answer),format))=>{
     self.transcript.text.set_output_format(format);
     self.transcript.finish_answer(output,id,&[answer],true)?;
    },
    Ok(_)=>{}, // Absence is normal for activities without a recorded answer.
    Err(error)=>output.print(&format!("Could not inspect State for a matching conversation: {}.\n",error.code))?,
   }
  }
  Ok(())
 }
 fn observe_exit(&mut self,output:&mut Console,id:TraceId,result:&protocol::interfaces::host::ExitStatus)->Result<(),Failure>{
  self.cancelled=result.cancellation_requested;
  self.uncertain_exit=result.uncertain;
  self.exit=if result.exit_code==Some(0)&&!result.uncertain&&result.code.is_none()&&!self.cancelled{0}else{1};
  if self.cancelled {output.print(if result.uncertain {"Cancellation requested; external effects are uncertain. Checking session availability.\n"}else{"Cancellation requested; process settlement confirmed. Interrupted tools may have external effects.\n"})?;}
  if self.exit!=0{output.print(&format!("[{id}] process ended: exit={:?}, code={:?}, uncertain={}\n",result.exit_code,result.code,result.uncertain))?;}
  Ok(())
 }
 // Completion polling and successor handover share the same finalization.
 async fn finish_activity(&mut self,options:&Options,output:&mut Console,id:TraceId)->Result<(),Failure>{
  if self.exit==0 {self.recover_answer(options,output).await?;}
  if !self.transcript.product_received{
   self.transcript.interrupt_answer(output,id)?;
   output.print(if self.transcript.reattached{"Earlier output from the detached interval is not replayed on this attachment.\n"}else{"No final product received on this live attachment.\n"})?;
  }
  if !self.transcript.settled_received {
   let (marker,purpose)=mrc_cli::progress::settlement(if self.cancelled&&!self.uncertain_exit{"cancellation requested"}else if self.exit==0{"completed"}else{"failed"},None,self.uncertain_exit);
   output.print_entry(presentation::model::Origin::System,purpose,&marker,"")?;
   self.transcript.settled_received=true;
  }
  if output.interactive(){
   let goals=Goals{endpoint:runtime::endpoint(&options.goal_binary)?,database:options.goal_database.clone()};
   match goals.get(goal::Selector::Id{id:self.goal.id.clone()}).await{
    Ok(goal)=>{let changed=self.goal.commands!=goal.commands;output.goal_commands(&goal,changed)?;self.goal.commands=goal.commands;}
    Err(error)=>{error.observation();output.print("Could not refresh Goal command bindings. Use /cmd list to reload.\n")?;}
   }
  }
  save_exec_stats(&self.goal,&self.transcript,output,self.exec_stats_path.as_deref())?;
  self.seen_activities.push_back(id);while self.seen_activities.len()>1024{self.seen_activities.pop_front();}
  self.transcript.deferred_turn_stats.flush(output,Some(id))?;
  self.completion=None;self.active=None;self.transcript.selected=None;self.transcript.reattached=false;
  Ok(())
 }
 async fn record(&mut self,options:&Options,output:&mut Console,record:Record)->Result<(),Failure>{
  // Broker output is only a candidate. Host confirms that this is a queued
  // activity for this Session and that the previous process has settled.
  if self.transcript.selected!=Some(record.trace_id)&&!self.seen_activities.contains(&record.trace_id) {
   if let Some(successor)=mrc_cli::attachment::successor(options.host()?,session_id(&self.goal)?,record.trace_id,self.active).await? {
     if let Some(previous)=successor.previous {
      self.observe_exit(output,previous.invocation_id,previous.result.as_ref().expect("settled predecessor"))?;
      self.finish_activity(options,output,previous.invocation_id).await?;
     }
     let activity=successor.activity;
     self.transcript.stop_answer(output)?;
     if self.transcript.selected.is_some(){save_exec_stats(&self.goal,&self.transcript,output,self.exec_stats_path.as_deref())?;}
     if let Some(id)=self.transcript.selected{self.seen_activities.push_back(id);}
     let id=activity.invocation_id;
     self.seen_activities.push_back(id);
     while self.seen_activities.len()>1024{self.seen_activities.pop_front();}
     self.active=Some(id);self.ambiguous.clear();self.completion=None;
     self.transcript.progress=Default::default();self.transcript.selected=Some(id);self.transcript.stats.select(id);self.transcript.exec_stats.select(id,false);
     self.transcript.deferred_turn_stats=Default::default();
     self.transcript.reattached=false;self.transcript.product_received=false;self.transcript.settled_received=false;self.transcript.carry=None;
     // Run owns this interaction's effective format.
     self.transcript.unit_active=true;
     self.transcript.text.set_schema(None);self.transcript.text.defer_answer(true);
   }
  }

  if record.component=="mrc-run" && record.kind==Kind::Lifecycle
   && self.transcript.selected==Some(record.trace_id) && !self.transcript.settled_received
   && record.values.get("").is_some_and(|value|value["event"]=="settled" && value["status"]=="completed") {
   self.recover_answer(options,output).await?;
  }
  self.transcript.record(output,record)
 }
 async fn open(options:&Options,goals:&Goals,goal:goal::Goal,presentation:presentation::Options,preferences:&mrc_cli::config::Preferences)->Result<(Self,mrc_cli::attachment::Attachment),Failure>{
  if let Some(expected)=options.expected_goal_revision && goal.revision!=expected {
   return Err(Failure::new("conflict",false).context("reason","Goal changed before attachment. Reopen the client from the intended source.")
    .context("expected_revision",expected).context("observed_revision",goal.revision));
  }
  // Association uses a revision-checked mutation. Its returned revision can
  // advance our own pin without adopting another launcher's definition.
  let goal=goals.associate(goal,options.host()?).await?;
  let attachment=mrc_cli::attachment::discover(options.host()?,session_id(&goal)?).await?;
  let viewer=Viewer::attach(options.host()?,options.broker.as_deref().ok_or_else(fail)?,&options.receiver,session_id(&goal)?,options.diagnostics).await?;
  let mut transcript=Transcript{deferred_turn_stats:Default::default(),unit_active:false,exec_stats:Default::default(),execution_sizes:preferences.execution_sizes,progress:Default::default(),reattached:false,carry:None,selected:None,product_received:false,settled_received:false,diagnostics:options.diagnostics,stats:Default::default(),text:Default::default()};
  transcript.text.configure_presentation(presentation);
  Ok((Self{investigation_target:options.target_choice.first().cloned(),exec_stats_path:preferences.exec_stats_path(),seen_activities:Default::default(),goal,viewer,transcript,active:None,ambiguous:Vec::new(),completion:None,exit:0,cancelled:false,uncertain_exit:false},attachment))
 }
}
async fn open_operator_terminal(options:&Options,prefs:&mrc_cli::config::Preferences,output:&mut Console)->Result<Option<mrc_cli::operator_terminal::Attachment>,Failure>{
 match mrc_cli::operator_terminal::Attachment::open(prefs).await {
  Ok(attachment)=>{
   *options.terminal_attachment.write().expect("terminal attachment")=Some(attachment.binding.clone());
   Ok(Some(attachment))
  },
  Err(error)=>{error.observation();output.print("Operator terminal unavailable for this attachment.\n")?;Ok(None)}
 }
}
async fn poll_ui(consumer:Option<&mrc_cli::capabilities::Consumer>,ui:&mut mrc_cli::capabilities::Session,picker:&mut mrc_cli::picker::Interaction,output:&mut Console,stats:&mrc_cli::stats::Stats,exec:&mrc_cli::exec_stats::ExecStats)->Result<(),Failure>{
 if let Some(consumer)=consumer {
  for message in consumer.read().await?.into_iter().take(1) {
   consumer.acknowledge(message.submission_id).await?;
   use protocol::{interfaces::cli::LiveCommand as C,validation::Validate};
   let operation=message.command["type"].as_str().ok_or_else(fail)?.to_owned();
   let result=(||{
    let command:C=serde_json::from_value(message.command).map_err(|e|fail().native_error(&e))?;
    command.validate().map_err(|e|fail().native_error(&e))?;
    let result=match command {
     C::PickerOpen{candidates}=>{if ui.detaching(){return Err(Failure::new("session_failed",false));}serde_json::to_value(picker.open(candidates,output)?)},
     C::PickerStatus{picker_id}=>serde_json::to_value(picker.status(picker_id)?),
     C::PickerDismiss{picker_id}=>serde_json::to_value(picker.dismiss(picker_id)?),
     command=>return ui.apply(command,stats,exec),
    };
    Ok(result.expect("owned picker result"))
   })();
   consumer.respond(message.submission_id,operation,result).await?;
  }
 }
 Ok(())
}
async fn choose_goal(options:&Options,output:&mut Console,current:&mut CurrentGoal,goals:&[goal::Goal],ui:&mut mrc_cli::capabilities::Session,picker:&mut mrc_cli::picker::Interaction,consumer:Option<&mrc_cli::capabilities::Consumer>)->Result<Option<String>,PickerError>{
 let candidates=goals.iter().filter(|g|g.active).map(|g|protocol::interfaces::cli::PickerCandidate{id:g.id.clone(),label:g.definition.name.clone()}).collect();
 choose_candidates(options,output,current,candidates,"mrc-goals",ui,picker,consumer).await
}
async fn choose_candidates(options:&Options,output:&mut Console,current:&mut CurrentGoal,candidates:Vec<protocol::interfaces::cli::PickerCandidate>,group:&'static str,ui:&mut mrc_cli::capabilities::Session,picker:&mut mrc_cli::picker::Interaction,consumer:Option<&mrc_cli::capabilities::Consumer>)->Result<Option<String>,PickerError>{
 let opened=picker.open_group(candidates,output,group).map_err(|error|{
  if matches!(error.code.as_str(),"input_invalid"|"conflict") {PickerError::Message(error.facts.get("reason").and_then(serde_json::Value::as_str).unwrap_or("Picker could not open: no valid candidates, no interactive terminal, or another picker is active.").into())}
  else{PickerError::Terminal(error)}
 })?;
 let mut tick=tokio::time::interval(std::time::Duration::from_millis(30));
 let result=async {loop {
  tokio::select! {
   _=tick.tick()=>{
    picker.poll(output).await?;
    if ui.detaching(){return Ok(None);}
    use protocol::interfaces::cli::PickerState;
    match picker.status(opened.picker_id)?.outcome {
     PickerState::Pending{..}=>{},PickerState::Selected{id}=>return Ok(Some(id)),
     PickerState::Dismissed{}=>return Ok(None),PickerState::Failed{code}=>return Err(Failure::new(code.as_str(),false)),
    }
    poll_ui(consumer,ui,picker,output,&current.transcript.stats,&current.transcript.exec_stats).await?;
   },
   record=current.viewer.events.recv()=>{
    match record {Some(Ok(record))=>current.record(options,output,record).await?,Some(Err(error))=>return Err(error),None=>return Err(Failure::new("session_failed",false))};
   },
   _=tokio::signal::ctrl_c()=>{picker.dismiss(opened.picker_id)?;},
  }
 }}.await;
 let cleanup=picker.close(output).await;
 if let Err(error)=cleanup{error.observation();if result.is_ok(){return Err(PickerError::Terminal(error));}}
 result.map_err(PickerError::Terminal)
}
async fn bind_state_commands(options:&Options,goal:&goal::Goal,catalogue:&mut mrc_cli::command_frontend::Catalogue,output:&mut Console)->Result<(),Failure>{
 // A failed or absent new binding must not expose the previous Goal's store.
 catalogue.unbind("state");
 catalogue.unbind("queue");
 if let Some(directory)=&options.runtime_directory {
  let binding=match mrc_cli::state_commands::profile_configured(directory,goal,&options.entry().auth().map_err(|e|fail().native(e))?,&options.setup_config()).await {
   Ok(profile)=>{
    if profile.runtime.queue {
     catalogue.bind_endpoint("queue",mrc_cli::component_commands::Commands::standard("mrc-host-client","mrc-host-client"),
       serde_json::json!({"host_socket_path":options.host()?}));
    }
    if let Some(context)=profile.runtime.context{
     let state=context.config.state;
     catalogue.bind_endpoint("state",mrc_cli::component_commands::Commands::configured(state.endpoint,"mrc-state"),serde_json::json!(state.config));
    }
    Ok(())
   }
   Err(error)=>Err(error),
  };
  if let Err(error)=binding {error.observation();output.print(&format!("State resource configuration unavailable: {}. No fallback resource selected.\n",error.code))?;}
 }
 output.set_component_commands(catalogue.completions());
 Ok(())
}
fn remember_navigation(options:&Options,goal_id:&str,pending:Option<TraceId>,output:&mut Console)->Result<(),Failure>{
 let result=options.navigation_path()
  .and_then(|path|mrc_cli::navigation::write(&path,&mrc_cli::navigation::LastGoal{goal_id:goal_id.into(),pending_activity:pending}));
 if let Err(error)=result {
  Failure::new("session_failed",false).native(error).context("resource","cli.last_goal_path").observation();
  output.print("Could not retain CLI navigation state (resources.cli.last_goal_path).\n")?;
 }
 Ok(())
}
fn pending_activity(current:&CurrentGoal)->Option<TraceId>{
 current.active.filter(|_|!current.transcript.product_received)
}
async fn recover_detached_answer(options:&Options,goal:&goal::Goal,id:TraceId,output:&mut Console,presentation:&presentation::Options)->Result<(),Failure>{
 let result=match options.runtime_directory.as_deref(){
  Some(dir)=>mrc_cli::last::read_detached_run_display(dir,goal,id,&options.entry().auth().map_err(|e|fail().native(e))?,&options.setup_config()).await,
  None=>Ok((mrc_cli::last::Last::NoState,None)),
 };
 match result {
  Ok((mrc_cli::last::Last::Answer(text),format))=>{
   output.print(&format!("Recovered answer from detached run {id}:\n"))?;
   output.print_styled(&mrc_cli::last::render(mrc_cli::last::Last::Answer(text).into_answer(format),presentation.clone()))?;
  },
  Ok((state,_))=>output.print(&format!("Detached run {id}: no matching completed answer recoverable ({state:?}). Live output is not replayed.\n"))?,
  Err(error)=>{error.observation();output.print(&format!("Could not recover detached run {id}: {}. Live output is not replayed.\n",error.code))?;},
 }
 Ok(())
}
async fn session(options:&Options,name:&str,exact:bool,once:Option<Vec<String>>,emergency:&mut mrc_emergency::Journal,transfer:&mut Option<mrc_cli::foreground::Transfer>)->Result<i32,Failure>{
 // Only initial configuration/attachment is emergency scope. Never wrap the
 // session loop or runtime results in this entry-local recording boundary.
 let startup:Result<_,Failure>=async {
 let entry=options.entry();
 let assets=entry.paths.cli_preferences.as_ref().and_then(|p|p.parent()).unwrap_or(&entry.paths.config);
 let local_directory=Some(assets);
 let preferences=mrc_cli::config::preferences(entry,options.config_path.as_deref().unwrap()).map_err(|e|fail().native_error(&e))?;
 let mut bindings=mrc_cli::config::bindings(assets).map_err(|e|fail().native_error(&e))?;
 if options.fixed_goal {bindings.fixed_goal();}
 let mut aliases=mrc_cli::aliases::Aliases::load(assets).map_err(|e|fail().native(e))?;
 if !options.environment_switching(&preferences) {bindings.disable_environment_switching();aliases.disable_environment_switching();}
 bindings.reconcile_commands(&aliases).map_err(|e|fail().context("keybindings",e))?;
 let mut output=Console::default();
 let style_directory=options.shared_presentation_directory.as_deref().or(local_directory.as_deref());
 let base = match options.theme {
  ThemeName::TokyoNights => mrc_cli::config::presentation::tokyo_nights(),
  ThemeName::TokyoNightsBright => mrc_cli::config::presentation::tokyo_nights_bright(),
  ThemeName::SilverAsh => mrc_cli::config::presentation::silver_ash(),
  ThemeName::WitchHazel => mrc_cli::config::presentation::witch_hazel(),
  ThemeName::CherryBlossom => mrc_cli::config::presentation::cherry_blossom(),
 };
 let presentation=match style_directory.map(|dir| mrc_cli::config::presentation::load_with_base(dir,base.clone())).transpose() {
  Ok(style)=>style.unwrap_or_else(||base.clone()),
  Err(error) if options.shared_presentation_directory.is_some()=>{
   output.print(&format!("Using built-in CLI appearance. Shared presentation could not be loaded: {error}\n"))?;
   base
  }
  Err(error)=>return Err(fail().native_error(&error)),
 };
 output.set_prompt_label(target_prompt(options,options.target_choice.first().map(String::as_str)).as_deref())?;
 output.configure_presentation(presentation.clone());
 if let Some(text)=&options.session_banner {output.print(&format!("{text}\n"))?;}
 output.set_bindings(bindings);
 let words=match local_directory.as_deref() {
  Some(dir)=>mrc_cli::config::load_vocabulary(dir).map_err(|error| {fail().native_error(&error)})?,
  None=>Vec::new(),
 };
 output.set_vocabulary(words);
 output.set_alias_names(aliases.names().filter(|n|*n!="/target" || !options.target_choice.is_empty()).map(str::to_owned).collect());
 let goals=Goals{endpoint:runtime::endpoint(&options.goal_binary)?,database:options.goal_database.clone()};
 let goal=if exact {goals.get(goal::Selector::Id{id:name.into()}).await?}else{goals.resolve(name).await?};
 output.select_history(preferences.prompt_history_dir(), &goal.id);
 let (current,attachment)=CurrentGoal::open(options,&goals,goal,presentation.clone(),&preferences).await?;
 Ok((preferences,presentation,output,goals,current,attachment,aliases))
 }.await;
 let (preferences,presentation,mut output,goals,mut current,attachment,aliases)=startup.map_err(|error|{
  entry_failure(emergency,"client_preparation_failed",&error);error
 })?;
 let mut previous_goal:Option<String>=None;
 let mut ui=mrc_cli::capabilities::Session::default();
 let mut picker=mrc_cli::picker::Interaction::default();let single=once.is_some();
 let mut component_commands=mrc_cli::command_frontend::Catalogue::default();
 if !single {
  component_commands.bind_endpoint("goal",mrc_cli::component_commands::Commands::configured(goals.endpoint.clone(),"mrc-goal"),serde_json::json!({"database_path":goals.database}));
  for (component,owner,config) in [
   ("mrc-host-client","host",serde_json::json!({"host_socket_path":options.host()?})),
   ("mrc-broker-client","broker",serde_json::json!({"broker_socket_path":options.broker.as_deref().ok_or_else(fail)?})),
   ("mrc-setup","setup",options.setup_config()),
   ("mrc-submit","submit",serde_json::json!({"output_broker":options.broker,"auth_directory":options.entry().auth().map_err(|e|fail().native(e))?,"setup_config":options.setup_config()})),
  ] {
   component_commands.bind_endpoint(owner,mrc_cli::component_commands::Commands::standard(component,component),config);
  }
  component_commands.bind_operation_config("submit","queue",serde_json::json!({"host_socket_path":options.host()?,"timeout_seconds":30}));
  if let Some(path)=preferences.exec_stats_path() {
   let binding:Result<(),Failure>=async {
    let executable=options.executable()?;
    let endpoint=runtime::endpoint(executable.to_str().ok_or_else(fail)?)?;
    let commands=mrc_cli::component_commands::Commands::configured(endpoint,"mrc-cli");
    component_commands.bind_endpoint("cli",commands,serde_json::json!({"database_path":path}));Ok(())
   }.await;
   if let Err(error)=binding{error.observation();output.print("CLI retained observation queries unavailable.\n")?;}
  }
  component_commands.bind_endpoint("auth",mrc_cli::component_commands::Commands::standard("mrc-auth","auth"),serde_json::json!({"directory":options.entry().auth().map_err(|e|fail().native(e))?}));
  bind_state_commands(options,&current.goal,&mut component_commands,&mut output).await?;
  if let Some(i)=&options.installation {
   for (owner,b) in &i.bindings{
    component_commands.bind_endpoint(owner,mrc_cli::component_commands::Commands::configured(b.endpoint.clone(),&b.component),b.config.clone());
   }
  }

 }
 let mut scratch_tasks:tokio::task::JoinSet<String>=tokio::task::JoinSet::new();
 let mut component_tasks:tokio::task::JoinSet<String>=tokio::task::JoinSet::new();
 let component_cancel=tokio_util::sync::CancellationToken::new();
 if let Some(words)=once {
  let mut prompt=words.join(" ");
  if prompt.is_empty(){tokio::io::stdin().take(protocol::interfaces::submit::MAX_PROMPT as u64+1).read_to_string(&mut prompt).await.map_err(|error|fail().native(error))?;}
  output.remember_input(&prompt)?;
  current.active=Some(submit(options,&goals,&mut current,Some(prompt),ui.effort()).await?);
 }else{
  if !options.fixed_goal {output.print(&format!("Goal: {}\n",current.goal.definition.name))?;}
  output.goal_commands(&current.goal,true)?;
  output.print("Type /help to list slash commands; /cli for client operations, /bin for configured components, and /live for running components.\n")?;
  if !options.target_choice.is_empty(){output.print(&format!("Use /target {} to select the investigation target.\n",options.target_choice.join("|")))?;}
  if std::env::var_os("MRC_FOREGROUND_CLIENT").is_some() {
   use mrc_cli::attachment::Attachment;
   let label=options.entry_name.as_deref().unwrap_or("destination");
   let state=match &attachment{Attachment::Idle=>"idle",Attachment::Selected{..}=>"run active",Attachment::Between{..}=>"between activities",Attachment::Ambiguous{..}=>"multiple activities active"};
   output.print(&format!("Entered {} · {state}.\n",mrc_cli::input::safe(label)))?;
  }
  // If the source was detached while an answer was pending, recover only that exact run.
  let active_on_attach=match &attachment {mrc_cli::attachment::Attachment::Selected{activity,..}=>Some(activity.invocation_id),_=>None};
  if let Some(id)=options.resume_trace.filter(|id|Some(*id)!=active_on_attach){recover_detached_answer(options,&current.goal,id,&mut output,&presentation).await?;}
  apply_attachment(attachment,options,&current.goal,&mut current.transcript,&mut output,&mut current.active,&mut current.ambiguous,true).await?;
  remember_navigation(options,&current.goal.id,pending_activity(&current),&mut output)?;
 }
 if !single {output.start()?;}
 let interactive=output.interactive();
 let mut terminal_attachment=if interactive && !single {
  open_operator_terminal(options,&preferences,&mut output).await?
 }else{None};
 let mut operator_ui=mrc_cli::operator_terminal::TerminalUi::default();
 let mut operator_tick=tokio::time::interval(std::time::Duration::from_millis(75));
 // The session loop is the sole terminal-input owner.
 let mut input_tick=tokio::time::interval(std::time::Duration::from_millis(10));
 let (input_sender,mut input_receiver)=tokio::sync::mpsc::channel(2);
 let mut input_tasks=tokio::task::JoinSet::new();
 if !single && !interactive {input_tasks.spawn(async move {
  let mut stdin=BufReader::new(tokio::io::stdin());
  loop {let line=mrc_cli::input::read_line(&mut stdin,protocol::interfaces::submit::MAX_PROMPT+2).await;let done=matches!(line,Ok(None));if input_sender.send(line).await.is_err()||done{break;}}
 });}

 let mut control_interval=tokio::time::interval(std::time::Duration::from_millis(250));
 let mut text_interval=tokio::time::interval(std::time::Duration::from_millis(50));
 let mut interval=tokio::time::interval(std::time::Duration::from_millis(250));
 let mut recovery_interval=tokio::time::interval(std::time::Duration::from_secs(1));
 let mut reconnect_interval=tokio::time::interval(std::time::Duration::from_secs(1));
 let mut connections=mrc_cli::connection::Connections::default();
 let mut registrations_pending=false;
 let mut live_goal=(current.goal.id.clone(),session_id(&current.goal)?.to_owned());
 let mut live_watch=mrc_cli::live_discovery::watch_host(options.host()?,session_id(&current.goal)?.into());
 let consumer=if let Some(path)=&options.live_binding {
  use std::io::Read;
  let mut bytes=vec![];
  std::io::Read::take(std::fs::File::open(path).map_err(|e|fail().native(e))?,65537).read_to_end(&mut bytes).map_err(|e|fail().native(e))?;
  let binding=protocol::codec::decode(&bytes,65536).map_err(|_|fail())?;
  Some(mrc_cli::capabilities::Consumer::publish(binding).await?)
 }else{None};
 let ui_instance=consumer.as_ref().map(|c|c.instance_id()).unwrap_or_else(client::trace);
 component_commands.bind_local(ui_instance,protocol::interfaces::cli::live_description())?;
 output.set_component_commands(component_commands.completions());
 let session_result:Result<(),Failure>=loop {
 let result:Result<(),Failure>=async { loop {
  if ui.detaching(){break;}
  if live_goal!=(current.goal.id.clone(),session_id(&current.goal)?.to_owned()) {
   component_commands.unbind_live();output.set_component_commands(component_commands.completions());
   *options.terminal_attachment.write().expect("terminal attachment")=None;
   if let Some(mut old)=terminal_attachment.take(){old.close().await;}
   if interactive && !single {terminal_attachment=open_operator_terminal(options,&preferences,&mut output).await?;}
   live_goal=(current.goal.id.clone(),session_id(&current.goal)?.to_owned());
   live_watch=mrc_cli::live_discovery::watch_host(options.host()?,session_id(&current.goal)?.into());
  }
  tokio::select!{
   update=live_watch.events.recv(),if !single=>{
    let result=match update {
     Some(Ok(update)) if update.session_id==session_id(&current.goal)?=>{
      for (set,error) in update.unavailable{error.observation();output.print(&format!("Live source {set} unavailable: {}. Its bindings are suspended.\n",error.code))?;}
      component_commands.replace_live(update.bindings)
     },
     Some(Ok(_))=>Err(Failure::new("input_invalid",false)),
     Some(Err(error))=>Err(error),None=>return Err(Failure::new("session_failed",false)),
    };
    match result {
     Ok(())=>{},
     Err(error)=>{
      component_commands.unbind_live();error.observation();
      output.print(&format!("Live discovery unavailable: {}. Live bindings cleared.\n",error.code))?;
     },
    }
    output.set_component_commands(component_commands.completions());
   },
   _=operator_tick.tick(),if terminal_attachment.is_some() && !picker.active()=>{
    if let Some(attachment)=terminal_attachment.as_ref() && let Err(error)=operator_ui.tick(attachment,&preferences,&mut output).await {
     error.observation();
     operator_ui.close(&mut output).await?;
     *options.terminal_attachment.write().expect("terminal attachment")=None;
     if let Some(mut old)=terminal_attachment.take(){old.close().await;}
     output.print("Operator terminal disconnected. Check the effects of any accepted command.\n")?;
    }
   },
   _=tokio::signal::ctrl_c()=>{if operator_ui.active(){continue;}ui.detach();output.print("\nDetached. Admitted runs continue.\n")?;break;},
   Some(result)=scratch_tasks.join_next(),if !scratch_tasks.is_empty()=>{
    output.print_styled(&current.transcript.text.close_styled())?;
    match result { Ok(text)=>output.print(&text)?, Err(_)=>output.print("Scratch read interrupted.\n")? }
   },
   Some(result)=component_tasks.join_next(),if !component_tasks.is_empty()=>{
    output.print_styled(&current.transcript.text.close_styled())?;
    match result {
     Ok(text)=>output.print(&text)?,
     Err(_)=>output.print("Component command task ended without a result; effects unconfirmed. Do not retry without inspection.\n")?,
    }
   },
   _=control_interval.tick(),if (consumer.is_some() || picker.active()) && !operator_ui.active()=>{
    picker.poll(&mut output).await?;
    if picker.active(){poll_ui(consumer.as_ref(),&mut ui,&mut picker,&mut output,&current.transcript.stats,&current.transcript.exec_stats).await?;}
    else if let Some(consumer)=consumer.as_ref(){
     if let Some(message)=consumer.read().await?.into_iter().next(){
      let operation=message.command["type"].as_str().ok_or_else(fail)?.to_owned();
      consumer.acknowledge(message.submission_id).await?;
      let result=match serde_json::from_value::<protocol::interfaces::cli::LiveCommand>(message.command){
       Ok(command)=>session_commands::Context{options,goals:&goals,preferences:&preferences,presentation:&presentation,current:&mut current,previous_goal:&mut previous_goal,ui:&mut ui,picker:&mut picker,output:&mut output,catalogue:&mut component_commands,connections:&mut connections,registrations_pending:&mut registrations_pending,consumer:Some(consumer),transfer:&mut *transfer}.apply(command).await,
       Err(error)=>Err(fail().native_error(&error)),
      };
      consumer.respond(message.submission_id,operation,result).await?;
     }
    }
    if ui.detaching(){break;}
   },
   _=text_interval.tick()=>{output.print_styled(&current.transcript.text.flush_styled())?;},
   event=current.viewer.events.recv(),if !connections.lost(mrc_cli::connection::Service::Broker)=>{let record=event.ok_or_else(||Failure::new("session_failed",false))??;current.record(options,&mut output,record).await?;},
   input=async {
    if interactive {
     loop {
      input_tick.tick().await;
      if !crossterm::event::poll(std::time::Duration::ZERO).map_err(|error|fail().native(error))? {continue;}
      let event=crossterm::event::read().map_err(|error|fail().native(error))?;
      match output.event(event,protocol::interfaces::submit::MAX_PROMPT)? {
       Input::Pending=>{},Input::Line(line)=>break Ok(Some((line,false))),Input::Command(command)=>break Ok(Some((command,true))),Input::Detach=>break Ok(None),
      }
     }
    }else{input_receiver.recv().await.unwrap_or(Ok(None)).map(|line|line.map(|line|(line,false))).map_err(|error|fail().native_error(&error))}
   },if !single && !picker.active() && !operator_ui.active()=>{
    output.print_styled(&current.transcript.text.close_styled())?;
    let (text,bound)=match input {Ok(Some((line,bound)))=>(line.trim_end_matches(['\r','\n']).to_owned(),bound),Ok(None)=>{ui.detach();if interactive{output.print("Detached. Admitted runs continue.\n")?;}break;},Err(error) if interactive=>return Err(error),Err(_)=>{output.print("Input line rejected: invalid UTF-8, read failure, or prompt too long.\n")?;continue;}};
    if interactive && !bound { output.print_submission(&text)?; }
    output.remember_input(&text)?;
    let original=text.trim();
    let requested=original.split_whitespace().next().unwrap_or("");
    if original=="/help" {
     output.print(&aliases.help_table(output.columns(), !options.target_choice.is_empty()))?;
     continue;
    }
    let help_name=original.strip_prefix("/help ").map(|q|format!("/{}",q.trim().trim_start_matches('/')))
     .or_else(||original.strip_suffix(" --help").map(str::to_owned));
    if let Some(help)=help_name.as_deref().and_then(|n|aliases.description(n)){
     output.print(&format!("{}\n",mrc_cli::input::safe(help.trim_end())))?;continue;
    }
    let activity=if aliases.needs_activity(requested) {
     match mrc_cli::attachment::discover(options.host()?,session_id(&current.goal)?).await {
      Ok(mrc_cli::attachment::Attachment::Selected{activity,..})=>Some(activity.invocation_id),
      Ok(mrc_cli::attachment::Attachment::Between{..}|mrc_cli::attachment::Attachment::Idle) if aliases.cancels_activity(requested)=>{
       match mrc_cli::attachment::between_notice(options.host()?,session_id(&current.goal)?).await{
        Ok(notice)=>output.print(&notice)?,Err(error)=>{error.observation();output.print("Could not inspect session ownership. No cancellation sent.\n")?;}
       }
       continue;
      },
      Ok(_)=>None,Err(error)=>{error.observation();output.print("Could not resolve current execution. Command was not sent.\n")?;continue;}
     }
    }else if current.ambiguous.is_empty(){current.active}else{None};
    if requested=="/status" && aliases.enabled_status() && let Some(id)=activity {
     if let Ok(view)=mrc_cli::inspect::position(options.host()?,id).await {
      let phase=view["position"]["phase"].as_str().unwrap_or("starting");
      let requested=view["requested"].as_str().map(|s|format!(" ({s} requested)")).unwrap_or_default();
      output.print(&format!("Run {id}: {phase}{requested}\n"))?;
     }
    }
    let text=match aliases.expand(&text,mrc_cli::ui_commands::Context{cli:ui_instance,run:activity,goal:&current.goal.id,session:current.goal.resources.session_id.as_deref(),queue:current.goal.resources.queue_id.as_deref()}) {
     Ok(text)=>text,Err(message)=>{output.print(&message)?;continue;}
    };
    let canonical=text.trim_start();
    let head=canonical.split_whitespace().next().unwrap_or("");
    let queue_command=matches!(head,"/q"|"/queue");
    if canonical.trim()=="/bin state" || canonical.trim()=="/bin queue" || canonical.starts_with("/bin state ") || canonical.starts_with("/help bin state")
      || canonical.starts_with("/bin queue ") || canonical.starts_with("/help bin queue") || queue_command {
     bind_state_commands(options,&current.goal,&mut component_commands,&mut output).await?;
    }
    if let Some(query)=mrc_cli::command_frontend::help_query(canonical) {
     if query=="cli" || query.starts_with("cli ") {
      let args=query.strip_prefix("cli").unwrap().trim();
      if let Some(mrc_cli::command_frontend::Resolution::Display(msg))=component_commands.resolve_client(ui_instance,&format!("{args} --help")){output.print(&msg)?;}
      continue;
     }
     if aliases.contains(&format!("/{query}")) {output.print("This shortcut is disabled.\n")?;continue;}
     let mut words=query.split_whitespace();
     if words.next()==Some("bin") && let Some(owner)=words.next() {
      if let Err(error)=component_commands.describe_owner(owner).await {
       error.observation();output.print(&format!("Component help unavailable for {owner}: {}.\n",error.code))?;continue;
      }
      output.set_component_commands(component_commands.completions());
     }
     output.print(&component_commands.help(&query))?;continue;
    }
    if let Some(owner)=component_commands.owner_needing_text_mapping(canonical){
     if let Err(error)=component_commands.describe_owner(owner).await{
      error.observation();output.print(&format!("Component description unavailable for {owner}: {}. Supply explicit JSON input or repair the endpoint.\n",error.code))?;continue;
     }
     output.set_component_commands(component_commands.completions());
    }
    let queue_bound=component_commands.has_owner("queue");
    let mut words=canonical.split_whitespace();
    let adding=matches!(words.next(),Some("/queue"|"/q")) && words.next()==Some("add") && words.next().is_some();
    if adding && queue_bound && current.goal.resources.queue_id.is_none(){
     match goals.associate_queue(current.goal.clone(),options.host()?).await {
      Ok(updated)=>current.goal=updated,
      Err(error)=>{error.observation();output.print(&format!("Queue association failed: {}. {}\n",error.code,serde_json::json!(error.facts)))?;continue;}
     }
    }
    let shortcut=mrc_cli::ui_commands::parse(&text,mrc_cli::ui_commands::Context{
     cli:ui_instance,run:activity,goal:&current.goal.id,session:current.goal.resources.session_id.as_deref(),queue:current.goal.resources.queue_id.as_deref().filter(|_|queue_bound)});
    let resolution=match shortcut {
     Some(Ok(mrc_cli::ui_commands::Parsed::Help(text)))=>Some(mrc_cli::command_frontend::Resolution::Display(text)),
     Some(Ok(mrc_cli::ui_commands::Parsed::Request(request)))=>Some(match request.resolve(&component_commands){
      Ok(invocation)=>mrc_cli::command_frontend::Resolution::Invoke(invocation),
      Err(error)=>{error.observation();mrc_cli::command_frontend::Resolution::Display(format!("Command not sent: {}. Facts: {}\n",error.code,serde_json::json!(error.facts)))},
     }),
     Some(Err(text))=>Some(mrc_cli::command_frontend::Resolution::Display(text)),
     None if head=="/cli"=>component_commands.resolve_client(ui_instance,canonical[4..].trim_start()),
     None=>component_commands.resolve(&text),
    };
    if let Some(resolution)=resolution {
     match resolution {
      mrc_cli::command_frontend::Resolution::Display(text)=>output.print(&text)?,
      mrc_cli::command_frontend::Resolution::Invoke(invocation)=>{
       if let Some(payload)=invocation.local_payload(){
        let operation=payload["type"].as_str().unwrap_or("").to_owned();
        let human=head!="/live";
        if operation=="scratch" && human {
         match serde_json::from_value(payload) {
          Ok(protocol::interfaces::cli::LiveCommand::Scratch{goal_id,scope,before}) if goal_id==current.goal.id=>{
           let target=session_commands::scratch_target(options,&current.goal);
           let name=current.goal.definition.name.clone();
           scratch_tasks.spawn(async move {target.display(&name,scope,before).await});
          },
          _=>output.print("Scratch target changed or the request was invalid.\n")?,
         }
         continue;
        }
        if operation=="goal_command" && payload["action"]=="run" {
         if !component_tasks.is_empty(){output.print("A component command is already running.\n")?;continue;}
         // Acknowledge before Goal refresh/runtime preparation can block, not
         // only when the script eventually produces output.
         output.print(&mrc_cli::goal_commands::starting_message(payload["name"].as_str(),payload["key"].as_str()))?;
         let started:Result<_,Failure>=async{
          let goal_id=payload["goal_id"].as_str().ok_or_else(fail)?;
          if goal_id!=current.goal.id{return Err(Failure::new("conflict",false));}
          let goal=goals.get(goal::Selector::Id{id:goal_id.into()}).await?;
          output.goal_commands(&goal,false)?;
          let job=session_commands::ShellJob::prepare(options,&goals,goal,payload["name"].as_str(),payload["key"].as_str()).await?;
          let cancel=component_cancel.child_token();
          Ok(async move {
           match job.run(&cancel).await{
            Ok(value)=>mrc_cli::inspect::render(&value),
            Err(error)=>invocation.render_local(Err(error)),
           }
          })
         }.await;
         match started{Ok(task)=>{component_tasks.spawn(task);},Err(e)=>{e.observation();output.print(&format!("Goal command failed: {} {}\n",e.code,serde_json::json!(e.facts)))?;}}
         continue;
        }
        let result=match serde_json::from_value(payload) {
         Ok(command)=>session_commands::Context{options,goals:&goals,preferences:&preferences,presentation:&presentation,current:&mut current,previous_goal:&mut previous_goal,ui:&mut ui,picker:&mut picker,output:&mut output,catalogue:&mut component_commands,connections:&mut connections,registrations_pending:&mut registrations_pending,consumer:consumer.as_ref(),transfer:&mut *transfer}.apply(command).await,
         Err(error)=>Err(Failure::new("input_invalid",false).native_error(&error)),
        };
        if human && operation=="target" && let Ok(value)=&result {
         output.print(&format!("Target for new submissions: {}. Available: {}.\n",value["target"].as_str().unwrap_or(""),options.target_choice.join("|")))?;
        }else if human && matches!(operation.as_str(),"wizard_open"|"spawn"|"environment_switch") && result.is_ok() {
        }else if human && matches!(operation.as_str(),"submit_prompt"|"edit"|"history_previous"|"history_next"|"command_mode"|"insert_mode"|"reasoning_mode"|"detach") && result.is_ok() {
        }else if human && matches!(operation.as_str(),"inspect"|"goal_command") && let Ok(value)=&result {
         output.print(&mrc_cli::inspect::render(value))?;
        }else if human && operation=="last_answer" && let Ok(value)=&result {
         let answer=serde_json::from_value(value.clone()).map_err(|_|fail())?;
         output.print_styled(&mrc_cli::last::render(answer,presentation.clone()))?;
        }else{output.print(&invocation.render_local(result))?;}
       }else if component_tasks.is_empty() || matches!(requested,"/pause"|"/resume"|"/cancel"|"/status"){
        let friendly=match (requested,canonical) {
         ("/quota"|"/account",s) if s.starts_with("/bin auth account_query ")=>Some(requested.to_owned()),
         ("/status",s) if s.starts_with("/bin host session_execution ")=>Some(requested.to_owned()),
         ("/cancel",s) if s.starts_with("/bin host activity_cancel ")=>Some(requested.to_owned()),
         (_,_) if queue_command=>Some(head.to_owned()),_=>None,
        };
        component_tasks.spawn(invocation.execute_display(component_cancel.child_token(),friendly,output.columns()));
       }
       else{output.print("A component command is still in progress; this request was not sent.\n")?;}
      },
     }
     continue;
    }
    if canonical.starts_with('/') {output.print_unsupported_command(text.trim())?;continue;}
    if bound {output.print("Invalid CLI command in keybinding.\n")?;continue;}
    if text.trim().is_empty(){continue;}
    if connections.lost(mrc_cli::connection::Service::Host) || connections.lost(mrc_cli::connection::Service::Broker) || registrations_pending {
     output.restore_input(&text)?;
     output.print("Connection unavailable. Input was not sent.\n")?;continue;
    }
    use mrc_cli::attachment::{self,Attachment};
    let owner=match attachment::discover(options.host()?,session_id(&current.goal)?).await {
     Ok(owner)=>owner,
     Err(error)=>{
      output.restore_input(&text)?;
      if error.connection.is_some(){return Err(error);}
      error.observation();
      output.print(&format!("Could not reach live control ({}). Input was not sent.\n",error.code))?;
      continue;
     }
    };
    match owner {
     Attachment::Selected{activity,accepts_steering:true} if current.active.is_none() || current.active==Some(activity.invocation_id)=>{
      if let Err(error)=steer(options.host()?,activity.invocation_id,text.clone()).await {
       output.restore_input(&text)?;
      if error.connection.is_some(){return Err(error);}
      error.observation();
       let status=if error.uncertain {"Steering delivery unconfirmed"} else {"Steering was not delivered"};
       output.print(&format!("{status} ({}).\n",error.code))?;
      }
     },
     Attachment::Idle | Attachment::Between{..} if current.active.is_none()=>{
      match submit(options,&goals,&mut current,Some(text.clone()),ui.effort()).await {
       Ok(id)=>current.active=Some(id),
       Err(error)=>{
        output.restore_input(&text)?;
        if error.connection.is_some(){return Err(error);}
        error.observation();
        let status=if error.uncertain {"Prompt admission unconfirmed"} else {"Prompt was not admitted"};
        output.print(&format!("{status} ({}).\n",error.code))?;
       }
      }
     },
     _=>{
      // Input entered while attached to A is never silently sent to B or
      // converted into a prompt, even if ownership changed during a keypress.
      output.restore_input(&text)?;
      output.print("The selected run cannot receive this steering. Input was not sent.\n")?;
     }
    }
   },
   _=reconnect_interval.tick(),if !single=>{
    use mrc_cli::connection::Service;
    for service in [Service::Host,Service::Broker] {
     if !connections.lost(service){continue;}
     let result=match service {
      Service::Host=>match client::control(options.host()?,client::trace(),Command::Status{}).await {
       Ok(Reply::Status{..})=>Ok(()),Ok(_)=>Err(Failure::new("session_failed",false)),Err(error)=>Err(error),
      },
      Service::Broker=>current.viewer.reconnect_output().await,
     };
     match result {
      Err(error) if error.connection==Some(service)=>continue,
      Err(error)=>return Err(error),
      Ok(())=>{},
     }
     connections.set_lost(service,false);
     output.print(match service {
      Service::Host=>"Host connection restored. Previous work has not been resubmitted.\n",
      Service::Broker=>"Output connection restored. Missed live output is not replayed.\n",
     })?;
     if service==Service::Broker {
      current.transcript.reattached=true;
      current.transcript.text.defer_answer(true);
     }
    }
    if registrations_pending && !connections.lost(Service::Host) && !connections.lost(Service::Broker) {
     current.viewer.refresh_registrations().await?;
     registrations_pending=false;
    }
   },
   _=recovery_interval.tick(),if current.active.is_none() && !single && !connections.lost(mrc_cli::connection::Service::Host)=>{
    recover(options,&current.goal,&mut current.transcript,&mut output,&mut current.active,&mut current.ambiguous).await?;
   },
   _=interval.tick(),if current.active.is_some() && !connections.lost(mrc_cli::connection::Service::Host)=>{
    let id=current.active.expect("selected activity");
    let inspected=if current.completion.is_none(){mrc_cli::attachment::inspect(options.host()?,id).await?}else{None};
    let interrupted=inspected.as_ref().is_some_and(|a|a.state==protocol::interfaces::host::ActivityState::Interrupted);
    if current.completion.is_none() && (inspected.is_none()||interrupted){
     output.print(if interrupted{"Host records the selected activity as interrupted; its outcome is unconfirmed.\n"}else{"The selected activity is no longer retained by Host; its outcome is unconfirmed.\n"})?;
     current.transcript.stop_answer(&mut output)?;
     save_exec_stats(&current.goal,&current.transcript,&mut output,current.exec_stats_path.as_deref())?;
     current.completion=None;current.active=None;current.transcript.selected=None;
     if single {current.exit=1;break;}
     continue;
    }
    if current.completion.is_none()
     && let Some(activity)=inspected
     && let Some(result)=activity.result {
      current.observe_exit(&mut output,id,&result)?;
      current.completion=Some(tokio::time::Instant::now()+std::time::Duration::from_secs(1));
    }
    if current.completion.is_some_and(|deadline|current.transcript.settled_received||tokio::time::Instant::now()>=deadline){
     current.finish_activity(options,&mut output,id).await?;
     if single{break;}
     if current.cancelled || current.uncertain_exit {
      recover(options,&current.goal,&mut current.transcript,&mut output,&mut current.active,&mut current.ambiguous).await?;
     }
    }
   }
  }
 }
 Ok(()) }.await;
 match result {
  Err(error) if !single && error.connection.is_some()=>{
   let service=error.connection.expect("connection failure");
   if service==mrc_cli::connection::Service::Host {
    component_commands.unbind_live();output.set_component_commands(component_commands.completions());
    live_watch=mrc_cli::live_discovery::watch_host(options.host()?,session_id(&current.goal)?.into());
   }
   if connections.set_lost(service,true) {
    error.observation();
    current.transcript.stop_answer(&mut output)?;
    output.print(match service {
     mrc_cli::connection::Service::Host=>"Host connection lost; waiting to reconnect. Previous work's outcome may be unconfirmed.\n",
     mrc_cli::connection::Service::Broker=>"Output connection lost; waiting to reconnect. Execution may still be running.\n",
    })?;
   }
   if error.uncertain {output.print("Request acknowledgement was lost; effects are unconfirmed. The request will not be retried.\n")?;}
   registrations_pending=true;
  },
  result=>break result,
 }
 };
 if let Err(error)=operator_ui.close(&mut output).await{error.observation();}
 if let Some(attachment)=terminal_attachment.as_mut(){attachment.close().await;}
 if let Err(error)=picker.close(&mut output).await{error.observation();}
 // Close on both success and failure; cleanup evidence does not replace the original failure.
 if let Some(consumer)=consumer {
  if let Err(error)=consumer.close().await {error.observation();}
 }
 // Restore normal terminal signal handling before waiting for direct commands.
 // Detach does not cancel a mutation; explicit Ctrl-C can stop its client.
 current.transcript.stop_answer(&mut output)?;
 output.finish()?;
 if !component_tasks.is_empty(){output.print("Waiting for component command settlement. Ctrl-C stops an independent client, not necessarily its remote effects.\n")?;}
 while !component_tasks.is_empty() {
  tokio::select! {
   Some(result)=component_tasks.join_next()=>match result {
    Ok(text)=>output.print(&text)?,
    Err(_)=>output.print("Component command task ended without a result; effects unconfirmed. Do not retry without inspection.\n")?,
   },
   _=tokio::signal::ctrl_c(),if !component_cancel.is_cancelled()=>{
    component_cancel.cancel();
    output.print("Stopping independent component client. Effects may be unconfirmed; inspect before retrying. Live owner replies retain their existing observation lifecycle.\n")?;
   },
  }
 }
 // Restore terminal ownership before reporting connection/backend errors too.

 session_result?;
 output.print_styled(&current.transcript.text.close_styled())?;
 output.finish()?;
 input_tasks.abort_all();while input_tasks.join_next().await.is_some(){}
 if !single && transfer.is_none(){remember_navigation(options,&current.goal.id,pending_activity(&current),&mut output)?;}
 current.viewer.close().await;
 Ok(if transfer.is_some(){0}else{current.exit})
}
async fn run(mut options:Options,emergency:&mut mrc_emergency::Journal,transfer:&mut Option<mrc_cli::foreground::Transfer>)->Result<i32,Failure>{
 if matches!(options.command,Some(Operation::Describe{..}|Operation::Invoke)) {
  return Ok(mrc_cli::capabilities::entry(matches!(options.command,Some(Operation::Describe{..}))).await);
 }
 if let Some(Operation::Wizard{binary:Some(binary)})=&options.command {
  return mrc_cli::wizard::session_selected(binary,options.wizard_tools_config.as_deref(),options.config_path.as_deref()).await;
 }
 let explicit_entry=options.config_path.is_some();
 use mrc_entry_config::collection::{self,Collection};
 if let Some(path)=&options.registry_path {
  if !path.is_absolute(){return Err(fail().context("registry_path",path).context("reason","Registry path must be absolute"));}
  // Launchers and explicit component convenience entries use the same selection.
  unsafe {std::env::set_var("MRC_REGISTRY_PATH",path);}
 }
 let registry=collection::path().map_err(|e|fail().native(e))?;
 options.registry_path=Some(registry.clone());
 if matches!(options.command,Some(Operation::Environments)) {
  let entries=Collection::read(&registry).map_err(|e|fail().native(e))?
   .ok_or_else(||fail().context("registry_path",&registry).context("reason","Environment registry is missing"))?;
  for (name,dest) in &entries.runtimes {
   println!("{}\t{}\t{}\t{}",name,dest.entry.display(),dest.launcher.display(),if entries.default.as_deref()==Some(name){"default"}else{""});
  }
  return Ok(0);
 }
 let env_entry=std::env::var_os("MRC_ENTRY_PATH").map(PathBuf::from);
 let inherited=!explicit_entry && options.runtime_name.is_none();
 let direct=options.config_path.take().or_else(||if inherited {env_entry.clone()}else{None});
 let direct_entry=direct.is_some();
 let initializing=matches!(options.command,Some(Operation::InitConfig));
 let init_ordinary=initializing && direct.is_none() && options.runtime_name.is_none();
 let open_wizard=matches!(options.command,Some(Operation::Wizard{..}));
 let collection=if open_wizard || direct.is_none() {
  Collection::read(&registry).map_err(|e|fail().native(e))?
 }else{None};
 let wizard=if open_wizard {Some(collection.as_ref().ok_or_else(||fail().context("registry_path",&registry).context("reason","Register a Wizard environment or use wizard --binary PATH"))?
  .get("wizard").map_err(|e|fail().native(e))?)}else{None};
 let ordinary=registry.parent().ok_or_else(fail)?.join("environments/ordinary/config.yaml");
 let path=if let Some(path)=direct {
  // An explicit path never inherits a potentially stale destination name.
  if inherited {options.entry_name=std::env::var("MRC_ENTRY_NAME").ok();}
  path
 }else if init_ordinary {
  collection.as_ref().and_then(|c|c.runtimes.get("ordinary"))
   .map(|dest|dest.entry.clone()).unwrap_or_else(||ordinary.clone())
 }else if open_wizard && collection.as_ref().is_some_and(|c|c.default.as_deref()==Some("wizard")) {
  return mrc_cli::wizard::registered_session(wizard.expect("selected wizard"),None,options.wizard_tools_config.as_deref()).await;
 }else {
  let entries=collection.as_ref().ok_or_else(||fail().context("registry_path",&registry)
   .context("reason","Environment registry is missing. On a fresh installation run mrc-witch for setup; explicit initialization uses mrc-cli init-config followed by mrc-wizard --init-config. Migrate an existing legacy layout explicitly."))?;
  let name=options.runtime_name.take().or_else(||entries.default.clone())
   .ok_or_else(||fail().context("registry_path",&registry).context("reason","Registry requires an existing default environment"))?;
  let dest=entries.get(&name).map_err(|e|fail().native(e))?;
  options.entry_name=Some(name);dest.entry.clone()
 };
 let path=mrc_entry_config::resolve_entry_path(&path).map_err(|e|fail().native(e))?;
 let other_runtime=options.entry_name.as_deref().filter(|name| *name!="ordinary");
 if initializing && other_runtime.is_some() {
  return Err(fail().context("reason","init-config only initializes ordinary; use the selected environment's explicit installation command"));
 }
 let registration=if initializing && (init_ordinary || options.entry_name.as_deref()==Some("ordinary")) {
  if collection.is_none() {
   for legacy in [mrc_entry_config::location("mrc").map_err(|e|fail().native(e))?,registry.with_file_name("runtimes.yaml")] {
    if std::fs::symlink_metadata(&legacy).is_ok() {
     return Err(fail().context("path",legacy).context("reason","Legacy configuration exists; explicitly migrate it before initializing an environment registry"));
    }
   }
  }
  let dest=collection::Destination{entry:path.clone(),launcher:options.executable()?.to_owned()};
  Some(Collection::prepare_registration(&registry,"ordinary",dest,true).map_err(|e|fail().native(e))?)
 }else{None};
 if initializing {mrc_entry_config::Entry::initialize(&path,false).map_err(|e|fail().native(e))?;}
 let entry=mrc_entry_config::Entry::load(&path).map_err(|e|{
  let repair=if other_runtime.is_some() {
   "Use the selected runtime's launcher to set up a missing entry. Check paths.config, paths.runtime_profile_dir and paths.tool_profile_dir in an existing entry.".to_owned()
  }else if e.kind()!=std::io::ErrorKind::NotFound || path.is_symlink() {
   "Check the selected entry and its paths.config, paths.runtime_profile_dir and paths.tool_profile_dir settings.".to_owned()
  }else if direct_entry {
   match path.to_str() {
    Some(file)=>format!("To create the selected entry, run:\n    mrc-cli --environment-config '{}' init-config",file.replace('\'', "'\\''")),
    None=>"The selected path is not UTF-8. Pass the original path to mrc-cli --environment-config FILE init-config.".to_owned(),
   }
  }else{
   "Create the missing ordinary entry with mrc-cli init-config.".to_owned()
  };
  let failure=fail().native(e).context("path",path.to_string_lossy()).context("repair",repair);
  if !explicit_entry || std::env::var_os("MRC_EMERGENCY_STATE_HOME").is_some(){entry_failure(emergency,"client_configuration_failed",&failure);}
  failure
 })?;
 if initializing {
  if let Some(pending)=registration {pending.publish().map_err(|e|fail().native(e))?;}
  return Ok(0);
 }
 *emergency=mrc_emergency::Journal::at_instance_state(mrc_emergency::Entry::MrcCli,env!("CARGO_PKG_VERSION"),entry.resource_path("cli.exec_stats_path").map_err(|e|fail().native(e))?.parent().ok_or_else(fail)?.to_owned());
 if let Some(Operation::Wizard{..})=&options.command {
  let prefs=mrc_cli::config::preferences(&entry,&path).map_err(|e|fail().native_error(&e))?;
  if options.wizard_tools(&prefs).is_none() {
   let file=entry.paths.config.join("installation.json");
   options.installation=mrc_invocation::installation::load_at(&file).map_err(|e|fail().native(e)
    .context("path",&file).context("repair","Start recovery directly with mrc-wizard or select wizard --binary PATH."))?;
  }
  let tools=options.wizard_tools(&prefs);
  if let Some(dest)=wizard {
   return mrc_cli::wizard::registered_session(dest,Some((&path,options.entry_name.clone())),tools).await;
  }
  return mrc_cli::wizard::session_selected(&prefs.wizard_binary,tools,Some(&path)).await;
 }
 if let Some(Operation::Keybindings{json})=options.command.as_ref(){
  let prefs=mrc_cli::config::preferences(&entry,&path).map_err(|e|fail().native_error(&e))?;
  let assets=entry.paths.cli_preferences.as_ref().and_then(|p|p.parent()).unwrap_or(&entry.paths.config);
  let mut effective=mrc_cli::config::bindings_layers(registry.parent().ok_or_else(fail)?,assets).map_err(|e|fail().native_error(&e))?;
  let mut aliases=mrc_cli::aliases::Aliases::load(assets).map_err(|e|fail().native(e))?;
  if !options.environment_switching(&prefs){effective.disable_environment_switching();aliases.disable_environment_switching();}
  if options.fixed_goal{effective.fixed_goal();}
  effective.reconcile_commands(&aliases).map_err(|e|fail().context("keybindings",e))?;
  let bindings=effective.effective();
  if *json {println!("{}",serde_json::to_string_pretty(&bindings).map_err(|e|fail().native_error(&e))?);}
  else {println!("{}",serde_yaml::to_string(&bindings).map_err(|e|fail().native_error(&e))?);}
  return Ok(0);
 }
 let mut output=Console::default();
 options.installation=mrc_invocation::installation::load_at(&entry.paths.config.join("installation.json")).map_err(|e|fail().native(e))?;
 options.config_path=Some(path);
 if options.goal_database.is_empty() {
  options.goal_database=entry.installed_goal().map_err(|e|fail().native(e))?.display().to_string();
 }
 options.runtime_directory.get_or_insert_with(||entry.paths.runtime_profile_dir.clone());
 if options.host.is_none(){options.host=Some(entry.resource_path("host.socket_path").map_err(|e|fail().native(e))?);}
 if options.broker.is_none(){options.broker=Some(entry.resource_path("broker.socket_path").map_err(|e|fail().native(e))?);}
 options.entry=Some(entry);
 let auto=options.command.is_none();
 let host=options.host().and_then(|path|if path.is_absolute(){Ok(path)}else{Err(fail().context("validation","Host socket must be absolute"))});
 if let Err(error)=host{entry_failure(emergency,"client_configuration_failed",&error);return Err(error);}
 if auto {
  let goals=Goals{endpoint:runtime::endpoint(&options.goal_binary)?,database:options.goal_database.clone()};
  if let Some(id)=options.resume_goal_id.clone(){
   options.resume_trace=options.resume_activity.as_deref().map(|id|id.parse::<TraceId>().map_err(|_|fail())).transpose()?;
   return session(&options,&id,true,None,emergency,transfer).await;
  }
  let remembered=match options.navigation_path().and_then(|p|mrc_cli::navigation::read(&p)){
   Ok(record)=>record,
   Err(error)=>{Failure::new("session_failed",false).native(error).context("resource","cli.last_goal_path").observation();output.print("Could not read last Goal; using the configured default.\n")?;None},
  };
  if let Some(record)=remembered {
   match goals.get(goal::Selector::Id{id:record.goal_id.clone()}).await {
    Ok(goal) if goal.active=>{options.resume_trace=record.pending_activity;return session(&options,&goal.id,true,None,emergency,transfer).await;},
    Ok(_)=>output.print("Remembered Goal is inactive; using the configured default.\n")?,
    Err(error) if error.goal_not_found()=>output.print("Remembered Goal no longer exists; using the configured default.\n")?,
    Err(error)=>return Err(error),
   }
  }
  let result=goals.call(goal::Operation::DefaultGet{},client::trace()).await?;
  let default:goal::DefaultResult=serde_json::from_value(result).map_err(|e|fail().native_error(&e))?;
  let Some(goal)=default.goal else {
   let path=options.config_path.as_deref().ok_or_else(fail)?;
   let quoted=format!("'{}'",path.to_string_lossy().replace('\'', "'\\''"));
   output.print(&format!("No default Goal is configured. To select an existing Goal in this environment:\n    mrc-setup default-goal NAME --environment-config {quoted}\nFor a new environment, run mrc-witch to set up Goals and profiles.\n"))?;
   return Ok(2);
  };
  return session(&options,&goal.id,true,None,emergency,transfer).await;
 }
 match options.command.as_ref().expect("explicit operation") {
  Operation::InitConfig|Operation::Keybindings{..}|Operation::Environments|Operation::Describe{..}|Operation::Invoke=>unreachable!("handled before Host validation"),
  Operation::Wizard{..}=>unreachable!("handled before Host validation"),
  Operation::Expose{target_id,export_id,config}=>{
   use std::io::Read;
   let mut bytes=Vec::new();std::fs::File::open(config).map_err(|error|fail().native(error).context("path",config))?.take(65537).read_to_end(&mut bytes).map_err(|error|fail().native(error).context("path",config))?;
   let export=protocol::codec::decode(&bytes,65536).map_err(|_|fail())?;
   let path=client::expose(options.broker.as_deref().ok_or_else(fail)?,target_id.clone(),export_id.clone(),export).await?;
   output.print(&format!("Output exposure ready: {path}\n"))?;Ok(0)
  },
  Operation::Start{goal}=>session(&options,goal,false,None,emergency,transfer).await,
  Operation::Ask{goal,prompt}=>session(&options,goal,false,Some(prompt.clone()),emergency,transfer).await,
  Operation::Steer{activity,text}=>{steer(options.host()?,activity.parse().map_err(|_|fail())?,text.join(" ")).await?;Ok(0)},
  Operation::Cancel{activity}=>{client::control(options.host()?,client::trace(),Command::Cancel{invocation_id:activity.parse().map_err(|_|fail())?}).await?;output.print("Cancellation requested.\n")?;Ok(0)}
 }
}
// Called only at explicit pre-runtime entry boundaries, never by Failure::report.
fn entry_failure(journal:&mut mrc_emergency::Journal,code:&str,error:&Failure){
 fn evidence(error:&Failure)->serde_json::Value{
  serde_json::json!({"code":error.code,"facts":error.facts,"uncertain":error.uncertain,
   "causes":error.causes,"dependencies":error.dependencies,
   "prior":error.prior.iter().map(evidence).collect::<Vec<_>>()})
 }
 startup_emergency(journal,code,serde_json::json!({"failure":evidence(error)}).as_object().expect("facts").clone());
}
// Only explicit startup sites call this. Never attach it to generic failure reporting.
fn startup_emergency(journal:&mut mrc_emergency::Journal,code:&str,facts:serde_json::Map<String,serde_json::Value>){
 journal.record_or_stderr(mrc_emergency::Phase::Startup,code,None,facts);
}
fn main(){
 let mut emergency=mrc_emergency::Journal::from_environment(mrc_emergency::Entry::MrcCli,env!("CARGO_PKG_VERSION"));
 if let Err(code)=mrc_invocation::observation::initialize("mrc-cli",env!("CARGO_PKG_VERSION")){
  // Initialization already resolved and cached this error; preserve its native facts.
  let error=mrc_invocation::observation::RetentionSelection::from_env().err().expect("failed observer initialization");
  startup_emergency(&mut emergency,"observer_configuration_failed",mrc_reporting::io_facts(&error));
  std::process::exit(code);
 }
 let runtime=match tokio::runtime::Builder::new_multi_thread().enable_all().build(){
  Ok(runtime)=>runtime,Err(error)=>{
   let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(None,None,None);
   startup_emergency(&mut emergency,"runtime_start_failed",mrc_reporting::io_facts(&error));
   let _=context.error("runtime_start_failed","Required asynchronous runtime could not start",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::Failed),false);
   std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});
  }
 };
 let mut transfer=None;
 let exit=runtime.block_on(main_async(&mut emergency,&mut transfer));
 runtime.shutdown_timeout(std::time::Duration::from_millis(100));
 if let Some(plan)=transfer.filter(|_|exit==0){
  let source=plan.reopen.binary.clone();
  let error=plan.replace();
  eprintln!("Environment transfer failed (source executable {source:?}): {error}");std::process::exit(1);
 }
 std::process::exit(exit);
}
async fn main_async(emergency:&mut mrc_emergency::Journal,transfer:&mut Option<mrc_cli::foreground::Transfer>)->i32{

 let options=match Options::try_parse(){Ok(options)=>options,Err(error)=>{
  if error.use_stderr(){startup_emergency(emergency,"invalid_cli",serde_json::json!({"source_exclusion":"Invalid argument values may contain credentials; not echoed","clap_kind":format!("{:?}",error.kind())}).as_object().expect("facts").clone());std::process::exit(Failure::new("invalid_cli",false).context("source_exclusion","Invalid argument values may contain credentials; not echoed").report(protocol::message::ErrorOutcome::Rejected));}
  use std::io::Write;if let Err(error)=write!(std::io::stdout().lock(),"{error}"){std::process::exit(Failure::new("output_delivery_failed",false).native(error).report(protocol::message::ErrorOutcome::DeliveryFailed));}return 0;
 }};
 let exit=match run(options,emergency,transfer).await{Ok(code)=>code,Err(error)=>{let outcome=if error.code=="output_delivery_failed"{protocol::message::ErrorOutcome::DeliveryFailed}else{protocol::message::ErrorOutcome::Failed};error.report(outcome)}};
 // Tokio's stdin reader can be blocked in the OS; no runtime work is owned here.
 if mrc_reporting::delivery_failed(){3}else{exit}
}

#[cfg(test)]
mod tests {
 #[test]
 fn reopen_preserves_source_launch_identity_and_validates_return_availability() {
  use clap::Parser;
  use std::os::unix::fs::PermissionsExt;
  let dir=tempfile::tempdir().unwrap();
  let binary=dir.path().join("source client");
  std::fs::write(&binary,"#!/bin/sh\nexit 0\n").unwrap();
  std::fs::set_permissions(&binary,std::fs::Permissions::from_mode(0o700)).unwrap();
  let mut options=super::Options::try_parse_from(["mrc-cli","--theme","cherry-blossom","--receiver","source-receiver"]).unwrap();
  options.executable=Ok(binary.clone());options.config_path=Some(dir.path().join("source.yaml"));options.entry_name=Some("source".into());
  let pending=client::trace();let reopen=options.reopen("source-goal",Some(pending)).unwrap();
  assert_eq!(reopen.binary,binary);assert_eq!(reopen.entry,options.config_path.clone().unwrap());assert_eq!(reopen.name.as_deref(),Some("source"));
  assert!(reopen.args.windows(2).any(|p|p==["--resume-goal-id","source-goal"]));
  assert!(reopen.args.windows(2).any(|p|p==["--resume-activity",pending.to_string().as_str()]));
  assert!(reopen.args.windows(2).any(|p|p==["--receiver","source-receiver"]));
  assert!(reopen.args.windows(2).any(|p|p==["--theme","cherry-blossom"]));
  reopen.validate().unwrap();
  std::fs::set_permissions(&binary,std::fs::Permissions::from_mode(0o600)).unwrap();
  assert_eq!(reopen.validate().unwrap_err().kind(),std::io::ErrorKind::PermissionDenied);
  std::fs::remove_file(&binary).unwrap();
  assert_eq!(reopen.validate().unwrap_err().kind(),std::io::ErrorKind::NotFound);
  // Invocation construction is not an existence guard for permanent switches.
  assert_eq!(options.reopen("source-goal",None).unwrap().binary,binary);
 }
 #[test]
 #[cfg(target_os="linux")]
 fn reopen_survives_atomic_install_while_source_runs() {
  use clap::Parser;
  use std::{fs,io::{Read,Write},os::unix::fs::PermissionsExt,process::{Command,Stdio}};
  if let Some(root)=std::env::var_os("MRC_CLI_REOPEN_FIXTURE") {
   let root=std::path::PathBuf::from(root);
   let mut options=super::Options::try_parse_from(["mrc-cli"]).unwrap();
   options.config_path=Some(root.join("source entry.yaml"));options.entry_name=Some("source".into());
   assert_eq!(options.executable().unwrap(),root.join("source-client"));
   fs::write(root.join("ready"),b"ready").unwrap();
   let mut byte=[0];std::io::stdin().read_exact(&mut byte).unwrap();
   assert_ne!(std::env::current_exe().unwrap(),root.join("source-client"),"fixture must reproduce the deleted running inode");
   let reopen=options.reopen("source-goal",None).unwrap();
   assert_eq!(reopen.binary,root.join("source-client"));
   let plan=mrc_cli::foreground::Transfer{registry:root.join("environments.yaml"),name:"other".into(),
    destination:mrc_entry_config::collection::Destination{entry:root.join("other.yaml"),launcher:root.join("other")},
    reopen,handoff:Some(serde_json::json!({"source":"opaque"}))};
   panic!("return failed: {}",plan.visit());
  }
  let dir=tempfile::tempdir().unwrap();let root=dir.path();let source=root.join("source-client");
  fs::copy(std::env::current_exe().unwrap(),&source).unwrap();
  fs::write(root.join("other"),"#!/bin/sh\nprintf 'destination-visited\\n'\n").unwrap();
  fs::set_permissions(root.join("other"),fs::Permissions::from_mode(0o700)).unwrap();
  let mut child=Command::new(&source).args(["--exact","tests::reopen_survives_atomic_install_while_source_runs","--nocapture"])
   .env("MRC_CLI_REOPEN_FIXTURE",root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
  let deadline=std::time::Instant::now()+std::time::Duration::from_secs(10);
  while !root.join("ready").exists() {
   if child.try_wait().unwrap().is_some() || std::time::Instant::now()>deadline {
    let _=child.kill();let output=child.wait_with_output().unwrap();panic!("fixture not ready: {output:?}");
   }
   std::thread::sleep(std::time::Duration::from_millis(10));
  }
  fs::write(root.join("replacement"),"#!/bin/sh\nprintf 'source-returned|%s|%s|%s|%s\\n' \"$MRC_ENTRY_NAME\" \"$MRC_ENTRY_PATH\" \"$1\" \"$2\"\n").unwrap();
  fs::set_permissions(root.join("replacement"),fs::Permissions::from_mode(0o700)).unwrap();
  fs::rename(root.join("replacement"),&source).unwrap();
  child.stdin.take().unwrap().write_all(b"x").unwrap();
  let deadline=std::time::Instant::now()+std::time::Duration::from_secs(10);
  while child.try_wait().unwrap().is_none() {
   if std::time::Instant::now()>deadline {let _=child.kill();panic!("fixture did not return: {:?}",child.wait_with_output().unwrap());}
   std::thread::sleep(std::time::Duration::from_millis(10));
  }
  let output=child.wait_with_output().unwrap();assert!(output.status.success(),"{output:?}");
  let stdout=String::from_utf8_lossy(&output.stdout);
  assert!(stdout.contains("destination-visited"),"{stdout}");
  assert!(stdout.contains(&format!("source-returned|source|{}|--resume-goal-id|source-goal",root.join("source entry.yaml").display())),"{stdout}");
  assert!(stdout.contains("Returning to the previous attachment."));
 }
 #[test]
 fn tokyo_nights_bright_is_default_and_original_remains_selectable() {
  use clap::Parser;
  let default=super::Options::try_parse_from(["mrc-cli"]).unwrap();
  assert!(matches!(default.theme,super::ThemeName::TokyoNights));
  let original=super::Options::try_parse_from(["mrc-cli","--theme","tokyo-nights"]).unwrap();
  assert!(matches!(original.theme,super::ThemeName::TokyoNights));
  let bright=super::Options::try_parse_from(["mrc-cli","--theme","tokyo-nights-bright"]).unwrap();
  assert!(matches!(bright.theme,super::ThemeName::TokyoNightsBright));
 }
 #[test]
 fn launcher_targets_are_optional_and_the_first_is_the_default(){
  use clap::Parser;
  let plain=super::Options::try_parse_from(["mrc-cli"]).unwrap();
  assert!(super::target_prompt(&plain,None).is_none());
  let opts=super::Options::try_parse_from(["mrc-cli","--prompt-label","wizard global >","--target-choice","ordinary","--target-choice","wizard"]).unwrap();
  assert_eq!(opts.target_choice,["ordinary","wizard"]);
  assert_eq!(super::target_prompt(&opts,Some("wizard")).as_deref(),Some("wizard global target:wizard >"));
 }
 #[test]
 fn wizard_command_needs_no_host_or_goal() {
  use clap::Parser;
  let options=super::Options::try_parse_from(["mrc-cli","wizard","--binary","/private/mrc-wizard"]).unwrap();
  assert!(options.host.is_none());assert!(matches!(options.command,Some(super::Operation::Wizard {binary:Some(_)})));
 }
 #[test]
 fn wizard_binding_argument_is_independent_of_host_and_investigation() {
  use clap::Parser;
  let options=super::Options::try_parse_from(["mrc-cli","--wizard-tools-config","/target/tools.json","wizard","--binary","/target/mrc-wizard"]).unwrap();
  assert!(options.host.is_none());
  assert_eq!(options.wizard_tools_config.as_deref(),Some(std::path::Path::new("/target/tools.json")));
 }
 use super::*;
 use serde_json::{json,Value};
 fn transcript()->Transcript {
  Transcript{deferred_turn_stats:Default::default(),unit_active:false,exec_stats:Default::default(),execution_sizes:true,progress:Default::default(),reattached:false,carry:None,selected:Some(client::trace()),product_received:false,settled_received:false,diagnostics:false,stats:Default::default(),text:Default::default()}
 }
 fn record(t:&Transcript,component:&str,kind:Kind,value:Value)->Record {
  serde_json::from_value(json!({"protocol":"mrc-output","version":2,"trace_id":t.selected.unwrap(),"timestamp_ms":1,"target_id":"cli.consolidations","component":component,"instance_id":"test","kind":kind,"surface":kind.name(),"values":{"":value}})).unwrap()
 }
 fn product(t:&Transcript)->Value {
  json!({"protocol":"mrc-component","version":1,"trace_id":t.selected.unwrap(),"result":{
   "understanding":{"id":"u1","scope_id":"scope","understanding_type":"consolidation","revision":1,"content":"summary","coverage":{"through_ordinal":1,"through_interaction_id":"i1"},"created_at":"2026-01-01T00:00:00Z"},
   "run_id":"0123456789abcdef0123456789abcdef",
   "sources":{"scope_id":"scope","policies":[],"consolidation":null,"history":{"after_ordinal":0,"through_ordinal":1,"complete":true,"interactions":[{"id":"i1","ordinal":1,"settled":true,"outcome":"completed"}]}},
   "budget":{"unit":"serialized_utf8_bytes","limit":1000,"used":100,"source_bytes":200}
  }})
 }
 #[test]
 fn deferred_turn_statistics_are_bounded_and_do_not_cross_activities(){
  let mut pending=DeferredTurnStats::default();let a=client::trace();let b=client::trace();
  pending.push(a,"mrc-turn",mrc_cli::progress::Fields::from("x".repeat(65536)));
  assert_eq!(pending.omitted,1);assert!(pending.entries.is_empty());
  pending.completed_through=7;
  pending.push(b,"mrc-turn",mrc_cli::progress::Fields::from("new"));
  assert_eq!(pending.trace,Some(b));assert_eq!(pending.completed_through,0);assert_eq!(pending.omitted,0);assert_eq!(pending.entries.len(),1);
  pending.flush(&mut Console::default(),Some(a)).unwrap();assert!(pending.entries.is_empty());
 }
 #[test]
 fn answer_statistics_ordering(){
  // Capture the real Console writer in a subprocess, not a second renderer.
  if let Ok(case)=std::env::var("MRC_CLI_ORDERING_FIXTURE") {
   let mut t=transcript();let id=t.selected.unwrap();let mut output=Console::default();
   let schema=json!({"type":"object","properties":{"summary":{"type":"string"}}});
   t.text.set_schema(Some(schema.clone()));
   let delta=|t:&Transcript,sequence:u64,text:&str|record(t,"mrc-run",Kind::Text,json!({"protocol":"mrc-component","version":1,"trace_id":id,
    "result":{"type":"text_delta","run_id":"11111111111111111111111111111111","turn":1,"sequence":sequence,"timestamp_ms":0,
     "delta":{"channel":"answer","output_index":0,"part_index":0,"phase":"final_answer","text":text}}}));
   let r=delta(&t,1,r#"{"summary":"Yes"#);t.record(&mut output,r).unwrap();
   output.print_styled(&t.text.flush_styled()).unwrap();
   if case!="contiguous" {let r=delta(&t,9,"lost suffix");t.record(&mut output,r).unwrap();}
   let mut stats=record(&t,"mrc-turn",Kind::Data,json!({"request_id":"r1","usage":{"input_tokens":10,"output_tokens":20}}));stats.surface="turn.stats".into();
   t.record(&mut output,stats.clone()).unwrap();t.record(&mut output,stats.clone()).unwrap();
   assert_eq!(t.deferred_turn_stats.entries.len(),1);assert!(!t.product_received);
   match case.as_str(){
    "failed"|"cancelled"=>{let r=record(&t,"mrc-run",Kind::Lifecycle,json!({"event":"settled","status":case}));t.record(&mut output,r).unwrap();},
    "closed"=>t.stop_answer(&mut output).unwrap(),
    "state"=>t.finish_answer(&mut output,id,&[r#"{"summary":"Yes, complete answer."}"#.into()],true).unwrap(),
    _=>{
     if case=="contiguous" {let r=delta(&t,2,r#", complete answer."}"#);t.record(&mut output,r).unwrap();}
     let result=record(&t,"mrc-run",Kind::Result,json!({"protocol":"mrc-component","version":1,"trace_id":id,"result":{
      "run_id":"11111111111111111111111111111111","result_complete":true,"texts":[r#"{"summary":"Yes, complete answer."}"#],
      "turns":1,"tool_calls_completed":0,"output_format":{"type":"json_schema","name":"answer","schema":schema,"strict":true}}}));
     t.record(&mut output,result).unwrap();
    },
   }
   assert!(t.deferred_turn_stats.entries.is_empty());
   t.record(&mut output,stats).unwrap();output.finish().unwrap();return;
  }
  for case in ["contiguous","gap","state","failed","cancelled","closed"] {
   let child=std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact","tests::answer_statistics_ordering","--nocapture"])
    .env("MRC_CLI_ORDERING_FIXTURE",case).env("NO_COLOR","1").env("TERM","dumb").output().unwrap();
   let stdout=String::from_utf8_lossy(&child.stdout);assert!(child.status.success(),"{case}: {stdout}\n{}",String::from_utf8_lossy(&child.stderr));
   assert_eq!(stdout.matches("tokens:").count(),1,"{case}: {stdout}");assert!(!stdout.contains("Yes[turn]"),"{case}: {stdout}");
   let stats=stdout.find("tokens:").unwrap();
   if matches!(case,"contiguous"|"gap"|"state") {
    assert!(stdout.contains("Yes, complete answer."),"{case}: {stdout}");assert_eq!(stdout.matches("complete answer.").count(),1,"{stdout}");
    assert!(stdout.find("complete answer.").unwrap()<stats,"{case}: {stdout}");
   }else{assert!(stdout.find("partial / unconfirmed").unwrap()<stats,"{case}: {stdout}");}
  }
 }
 #[test]
 fn multi_turn_statistics_stay_with_work(){
  if let Ok(case)=std::env::var("MRC_CLI_MULTI_TURN_FIXTURE") {
   let mut t=transcript();let id=t.selected.unwrap();let mut output=Console::default();
   let structured=case.starts_with("structured");
   let schema=json!({"type":"object","properties":{"summary":{"type":"string"}}});
   if structured {t.text.set_schema(Some(schema.clone()));}
   let delta=|t:&Transcript,turn:usize,sequence:u64,phase:&str,text:&str|record(t,"mrc-run",Kind::Text,json!({
    "protocol":"mrc-component","version":1,"trace_id":id,"result":{"type":"text_delta",
    "run_id":"11111111111111111111111111111111","turn":turn,"sequence":sequence,"timestamp_ms":0,
    "delta":{"channel":"answer","output_index":0,"part_index":0,"phase":phase,"text":text}}}));
   let stats=|t:&Transcript,n:u64|{let mut r=record(t,"mrc-turn",Kind::Data,json!({"request_id":format!("r{n}"),
    "usage":{"input_tokens":n,"output_tokens":10}}));r.surface="turn.stats".into();r};
   let boundary=|t:&Transcript,event:&str,turn:usize|{let mut r=record(t,"mrc-run",Kind::Data,json!({
    "run_id":"11111111111111111111111111111111","event_data":{"event":event,"turn":turn,"tool_index":1,"tool_calls":2}}));
    r.surface="progress".into();r};
   let r=delta(&t,1,1,"commentary","Checking the file.");t.record(&mut output,r).unwrap();
   let r=stats(&t,101);t.record(&mut output,r).unwrap();
   assert!(t.deferred_turn_stats.entries.is_empty(),"commentary must not hold usage until Run completion");
   let preface=if structured {r#"{"summary":"Tool preface."}"#}else{"Tool preface."};
   let r=delta(&t,2,2,"final_answer",preface);t.record(&mut output,r).unwrap();
   let delayed=case.ends_with("delayed");
   if !delayed {let r=stats(&t,202);t.record(&mut output,r).unwrap();assert_eq!(t.deferred_turn_stats.entries.len(),1);}
   // A single-tool transition produces no visible Progress entry but must still
   // release usage. Also cover batches and a missing tool-boundary fallback.
   let (event,turn)=if case.contains("batch") {("tool_batch",2)}else if case.contains("next") {("model_started",3)}else{("tool_started",2)};
   let r=boundary(&t,event,turn);t.record(&mut output,r).unwrap();
   assert!(t.deferred_turn_stats.entries.is_empty());
   if delayed {let r=stats(&t,202);t.record(&mut output,r).unwrap();assert!(t.deferred_turn_stats.entries.is_empty());}
   let r=delta(&t,3,3,"final_answer",if structured {r#"{"summary":"Yes"#}else{"Yes"});t.record(&mut output,r).unwrap();
   output.print_styled(&t.text.flush_styled()).unwrap();
   let r=delta(&t,3,9,"final_answer","untrusted suffix");t.record(&mut output,r).unwrap();
   // Late older progress is not final-answer completion.
   let r=stats(&t,303);t.record(&mut output,r.clone()).unwrap();t.record(&mut output,r).unwrap();
   for (event,turn) in [("tool_started",1),("tool_completed",2),("model_started",3)] {
    let r=boundary(&t,event,turn);t.record(&mut output,r).unwrap();
    assert_eq!(t.deferred_turn_stats.entries.len(),1,"older boundaries must not interrupt the newer answer");
   }
   let final_text=if structured {r#"{"summary":"Yes, complete answer."}"#}else{"Yes, complete answer."};
   let format=if structured {json!({"type":"json_schema","name":"answer","schema":schema,"strict":true})}else{json!({"type":"text"})};
   let r=record(&t,"mrc-run",Kind::Result,json!({"protocol":"mrc-component","version":1,"trace_id":id,"result":{
    "run_id":"11111111111111111111111111111111","result_complete":true,"texts":[preface,final_text],
    "turns":3,"tool_calls_completed":2,"output_format":format}}));
   t.record(&mut output,r).unwrap();assert!(t.deferred_turn_stats.entries.is_empty());
   for n in [101,202,303] {let r=stats(&t,n);t.record(&mut output,r).unwrap();}
   output.finish().unwrap();return;
  }
  for case in ["plain-tool","structured-tool","structured-batch","structured-next","plain-delayed","structured-delayed"] {
   let child=std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact","tests::multi_turn_statistics_stay_with_work","--nocapture"])
    .env("MRC_CLI_MULTI_TURN_FIXTURE",case).env("NO_COLOR","1").env("TERM","dumb").output().unwrap();
   let stdout=String::from_utf8_lossy(&child.stdout);assert!(child.status.success(),"{case}: {stdout}\n{}",String::from_utf8_lossy(&child.stderr));
   assert_eq!(stdout.matches("tokens:").count(),3,"{case}: {stdout}");
   assert!(stdout.find("tokens: 101").unwrap()<stdout.find("Tool preface.").unwrap(),"{case}: {stdout}");
   let answer=stdout.find("Yes, complete answer.").unwrap_or_else(||panic!("{case}: {stdout}"));
   assert!(stdout.find("tokens: 202").unwrap()<answer,"{case}: {stdout}");
   assert!(answer<stdout.find("tokens: 303").unwrap(),"{case}: {stdout}");
   assert_eq!(stdout.matches("complete answer.").count(),1,"{case}: {stdout}");
  }
 }
 #[test]
 fn late_text_cannot_reopen_a_completed_answer() {
  let mut t = transcript();
  t.product_received = true;
  let delta = json!({"protocol":"mrc-component","version":1,"trace_id":t.selected.unwrap(),
   "result":{"type":"text_delta","run_id":"11111111111111111111111111111111","turn":1,"sequence":1,
    "timestamp_ms":0,"delta":{"channel":"answer","output_index":0,"part_index":0,"text":"Late draft"}}});
  let r = record(&t, "mrc-run", Kind::Text, delta);
  t.record(&mut Console::default(), r).unwrap();
  assert!(t.text.flush().is_empty());
 }
 #[test]
 fn admission_and_input_do_not_settle_selected_run(){
  let mut t=transcript();
  let mut r=record(&t,"mrc-run",Kind::Lifecycle,json!({"turn_number":89}));r.surface="interaction.admitted".into();
  t.record(&mut Console::default(),r.clone()).unwrap();
  t.record(&mut Console::default(),r).unwrap();
  let mut input=record(&t,"mrc-run",Kind::Data,json!({"messages":[{"role":"user","content":"engine prompt"}]}));input.surface="conversation.input".into();
  t.record(&mut Console::default(),input).unwrap();
  assert!(!t.settled_received);
 }
 #[test]
 fn background_flow_progress_survives_selected_run_filter(){
  let mut t=transcript();t.settled_received=true;
  let worker=client::trace();assert_ne!(Some(worker),t.selected);
  let mut r=record(&t,"mrc-flow",Kind::Data,json!({
   "flow_id":client::trace(),"queue_id":"queue","session_id":"session","worker":worker,"event":"blocked","index":0,"total":6,
   "item_id":client::trace(),"phase":"implement","finished":0,"activity":null,
   "implementation":null,"preparation":null,"decision_required":false,"blocked":"fixture failure","report_refs":[]}));
  r.trace_id=worker;r.surface="progress".into();
  assert!(matches!(t.progress_entries(&r).as_slice(),[mrc_cli::progress::Entry::Flow{marker,purpose:presentation::model::Purpose::Error,..}] if marker=="<flow 1/6: blocked · 0/6 finished>"));
  for (phase,label) in [("prepare","<flow 1/6: preparing>"),("implement","<flow 1/6: implementing>")] {
   let mut phase_record=r.clone();
   let values=phase_record.values.get_mut("").unwrap();
   values["event"]=json!("phase_changed");values["phase"]=json!(phase);values["blocked"]=Value::Null;
   assert!(matches!(t.progress_entries(&phase_record).as_slice(),[mrc_cli::progress::Entry::Flow{marker,..}] if marker==label));
   phase_record.values.get_mut("").unwrap()["event"]=json!("dispatched");
   assert!(matches!(t.progress_entries(&phase_record).as_slice(),[mrc_cli::progress::Entry::Status(_)]));
  }
  let selected=t.selected;t.record(&mut Console::default(),r).unwrap();assert_eq!(t.selected,selected);assert!(t.settled_received);
 }
 #[test]
 fn provider_retry_wait_is_a_warning_not_completion(){
  let mut t=transcript();t.unit_active=true;
  let mut r=record(&t,"mrc-turn",Kind::Data,json!({"attempt":1,
   "delay_seconds":310,"provider_delay_seconds":310,"reason":"provider_stream_error"}));
  r.surface="provider.retry".into();
  assert!(matches!(t.progress_entries(&r).as_slice(),[mrc_cli::progress::Entry::ProviderWait(marker)]
   if marker=="<provider retry: waiting 5m 10s · attempt 1 · provider_stream_error>"));
  t.record(&mut Console::default(),r).unwrap();
  assert!(t.unit_active);assert!(!t.settled_received);assert!(!t.product_received);
 }
 #[test]
 fn incorporated_steering_is_a_separate_transcript_heading(){
  let mut t=transcript();t.progress.attached(true);
  let mut r=record(&t,"mrc-run",Kind::Data,json!({"messages":[{"role":"user","content":"change direction\nkeep this detail"}]}));
  r.surface="conversation.steering".into();
  let mut output=Console::default();t.record(&mut output,r).unwrap();
  assert!(!t.settled_received);
 }

 #[test]
 fn host_is_one_global_selection_before_or_after_the_command(){
  for args in [vec!["mrc-cli","--host","/tmp/host.sock","start","test"],vec!["mrc-cli","start","--host","/tmp/host.sock","test"]] {
   let options=Options::try_parse_from(args).unwrap();assert_eq!(options.host().unwrap(),std::path::Path::new("/tmp/host.sock"));
  }
  let options=Options::try_parse_from(["mrc-cli","start","test"]).unwrap();assert!(options.host().is_err());
 }
 #[test]
 fn tool_selection_flags_are_retired(){
  for flag in ["--no-tools", "--tool-profile", "--tool-directory"] {
   assert!(Options::try_parse_from(["mrc-cli",flag,"start","/goal"]).is_err());
  }
 }
 #[test]
 fn publication_progress_does_not_confirm_publication(){
  use mrc_cli::progress::Entry;
  let mut t=transcript();
  let mut context=record(&t,"mrc-context",Kind::Data,json!({"history":{"after_ordinal":2,"through_ordinal":5}}));
  context.surface="context.prepared".into();
  assert!(matches!(t.progress_entries(&context).as_slice(),[Entry::Status(_)]));
  for (surface,value) in [
   ("consolidation.synthesis",json!({"expected_revision":2,"coverage":{"through_ordinal":5},"max_model_invocations":1,"max_tool_calls":0})),
   ("consolidation.publication",json!({"expected_revision":2,"through_ordinal":5,"content_bytes":123}))
  ] {
   let mut r=record(&t,"mrc-consolidate",Kind::Data,value);r.surface=surface.into();
   let entries=t.progress_entries(&r);
   let [Entry::Status(fields)]=entries.as_slice() else {panic!("missing consolidation progress")};
   assert!(!fields.plain().contains("Published"));
   t.record(&mut Console::default(),r.clone()).unwrap();
   assert!(!t.product_received);
   r.trace_id=client::trace();assert!(t.progress_entries(&r).is_empty());
  }
  t.settled_received=true;assert!(t.progress_entries(&context).is_empty());
 }
 #[test]
 fn activity_settlement_does_not_invent_a_product(){
  let mut t=transcript();
  let r=record(&t,"mrc-run",Kind::Lifecycle,json!({"event":"settled","status":"completed","error":null,"uncertain":false}));
  t.record(&mut Console::default(),r).unwrap();
  assert!(t.settled_received);assert!(!t.product_received);
 }
 #[test]
 fn accepted_publication_is_the_final_product(){
  let mut t=transcript();let r=record(&t,"mrc-consolidate",Kind::Result,product(&t));
  t.record(&mut Console::default(),r).unwrap();assert!(t.product_received);assert!(t.carry.is_none());
 }
 #[test]
 fn invalid_publication_does_not_claim_success(){
  let mut t=transcript();let mut value=product(&t);value["result"]["understanding"]["coverage"]["through_ordinal"]=json!(2);
  let r=record(&t,"mrc-consolidate",Kind::Result,value);
  assert!(t.record(&mut Console::default(),r).is_err());assert!(!t.product_received);
 }
 #[test]
 fn failure_does_not_confirm_publication(){
  let mut t=transcript();let r=record(&t,"mrc-consolidate",Kind::Error,json!({"code":"conflict","message":"Consolidation did not complete"}));
  t.record(&mut Console::default(),r).unwrap();assert!(!t.product_received);
 }
}
