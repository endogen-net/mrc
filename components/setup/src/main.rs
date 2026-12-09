use clap::{Parser, Subcommand};
use mrc_setup::setup;
use mrc_wire_session::setup as contract;
use protocol::validation::Validate;
use std::{io::{BufRead, Write}, path::PathBuf};
#[derive(Parser)]
#[command(name="mrc-setup",about="MRC runtime and tool profile management")]
struct Cli {
 #[command(subcommand)] command:Option<Command>,
}
#[derive(Subcommand)]
enum Command {
 /// Create the built-in reference files in their ordinary configuration directories.
 InitProfiles,
 /// Preview a complete local ordinary default. --create explicitly publishes a fresh setup.
 OrdinaryDefault {
  #[arg(long)] environment_config:PathBuf,
  #[arg(long)] account:String,
  #[arg(long)] workdir:PathBuf,
  /// Create new profiles, Gate config, stores and /main. Services remain operator-managed.
  #[arg(long)] create:bool,
 },
 /// Enable interactive commands on the existing editable default-custom runtime.
 EnableOperatorTerminal {
  #[arg(long)] environment_config:Option<PathBuf>,
  /// Installed executable on the executor (defaults to the sibling of mrc-setup).
  #[arg(long)] tool_binary:Option<PathBuf>,
 },
 /// Check a saved runtime definition and its explicit discovery endpoints.
 CheckRuntime { path:PathBuf, #[arg(long)] account:Option<String>, #[arg(long="environment-config", alias="config-path")] config_path:Option<PathBuf> },
 /// Explicitly split legacy embedded tools; retains an exact-byte v1 backup.
 MigrateRuntimeTools { path:PathBuf, #[arg(long)] tool_directory:PathBuf, #[arg(long)] tool_name:String },
 DefaultGoal { name: Option<String>, #[arg(long, conflicts_with="name")] clear: bool, #[arg(long, default_value="mrc-goal")] goal_binary: PathBuf, #[arg(long="environment-config", alias="config-path")] config_path:Option<PathBuf> },
 Invoke, Describe { #[arg(long,required=true)] json:bool } }
fn diagnostic_selected(targets:&[protocol::output::Target],code:&str,trace:Option<protocol::TraceId>,request_id:Option<String>,exit:i32,uncertain:bool)->i32 {
 let context=mrc_reporting::Reporter::new("mrc-setup",env!("CARGO_PKG_VERSION")).context(trace,request_id,None);
 let outcome=if exit==2{protocol::message::ErrorOutcome::Rejected}else if exit==3{protocol::message::ErrorOutcome::DeliveryFailed}else{protocol::message::ErrorOutcome::Failed};
 match context.error(code,"Profile operation did not complete",Default::default(),Some(outcome),uncertain) {
  Ok(report)=>{if let Some(trace)=trace{mrc_setup::publication::Publisher::new(targets,trace,"mrc-setup",mrc_reporting::instance_id()).emit(protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}exit},Err(_)=>3,
 }
}
fn diagnostic(c:&str,t:Option<protocol::TraceId>,id:Option<String>,exit:i32,u:bool)->i32{diagnostic_selected(&[],c,t,id,exit,u)}
fn invoke()->i32 {
 let mut bytes=Vec::new();
 if let Err(error)=std::io::Read::take(std::io::stdin().lock(),(contract::MAX_REQUEST+1)as u64).read_until(b'\n',&mut bytes){return failure_exit(&mrc_setup::Failure::new("input_read_failed",false).native(&error),None,None,1,&[]);}

 if bytes.last()!=Some(&b'\n'){return diagnostic("input_incomplete",None,None,2,false);}
 let value=match protocol::codec::decode_value_detailed(&bytes,contract::MAX_REQUEST){Ok(value)=>value,Err(error)=>{return failure_exit(&mrc_setup::Failure::new("input_invalid",false).context("validation",error.location()).context("source_exclusion","input configuration may contain credentials; bytes excluded"),None,None,2,&[]);}};
 let request:contract::Request=match serde_json::from_value::<contract::Request>(value).map_err(protocol::codec::DecodeError::Shape).and_then(|r|{r.validate().map_err(protocol::codec::DecodeError::Validation)?;Ok(r)}){Ok(r)=>r,Err(error)=>{return failure_exit(&mrc_setup::Failure::new("input_invalid",false).context("validation",error.location()).context("source_exclusion","input configuration may contain credentials; bytes excluded"),None,None,2,&[]);}};
 let targets=request.0.output_targets.clone();let delivery_mode=request.0.result_delivery;
 let diagnostic=|c,t,id,exit,u|diagnostic_selected(&targets,c,t,id,exit,u);
 let changed=matches!(request.0.operation.as_str(),"profile_replace"|"profile_create"|"profile_delete"|"tool_profile_replace"|"tool_profile_create"|"tool_profile_delete");let trace=request.0.trace_id;let id=request.0.request_id;
 let tool=request.0.operation.starts_with("tool_profile_");
 let mut input=request.0.input;
 let directory=match &mut input {
  contract::Input::Resolve(i)=>&mut i.directory,
  contract::Input::List{directory}|contract::Input::Create{directory,..}|contract::Input::Replace{directory,..}=>directory,
 };
 if directory.as_os_str().is_empty(){
  let selected=if tool{&request.0.config.tool_directory}else{&request.0.config.runtime_directory};
  let Some(selected)=selected else{return failure_exit(&mrc_setup::Failure::new("input_invalid",false).context("missing","profile directory"),Some(trace),id,2,&targets);};
  *directory=selected.clone();
 }
 let result=if tool {mrc_setup::tool_profiles::operate_environment(&request.0.operation,input,&request.0.config)}else{mrc_setup::profiles::operate_configured(&request.0.operation,input,&request.0.config)};
 let runtime=match result{Ok(r)=>r,Err(f)=>{let exit=if f.code.as_str()=="input_invalid"{2}else{1};return failure_exit(&f,Some(trace),id,exit,&targets);}};
 let product=protocol::component::Product{protocol:protocol::component::ComponentProtocol::Component,version:1,trace_id:trace,request_id:id.clone(),result:runtime};
 let bytes=match protocol::codec::encode(&product,contract::MAX_RESPONSE){Ok(b)=>b,Err(_)=>{return diagnostic("response_limit",Some(trace),id,1,changed);}};
 let publisher=mrc_setup::publication::Publisher::new(&targets,trace,"mrc-setup",mrc_reporting::instance_id());publisher.emit(protocol::output::Kind::Result,&product);
 if delivery_mode==protocol::output::ResultDelivery::Targets{return 0;}
 if let Err(error)=std::io::stdout().lock().write_all(&bytes).and_then(|_|std::io::stdout().lock().write_all(b"\n")){
  let mut failure=mrc_setup::Failure::new("output_delivery_failed",false).native(&error);failure.facts.insert("operation_completed".into(),serde_json::json!(true));failure.facts.insert("changed_storage".into(),serde_json::json!(changed));
  return failure_exit(&failure,Some(trace),id,3,&targets);
 }0
}
fn check_bindings(direct:Option<&std::path::Path>)->std::io::Result<contract::Config> {
 use mrc_entry_config::{collection,selected};
 // A complete standalone profile can be checked without any installed environment.
 if direct.is_none() && std::env::var_os("MRC_ENTRY_PATH").is_none() {
  let registry=collection::path()?;
  if collection::Collection::read(&registry)?.is_none(){return Ok(Default::default());}
 }
 let (_,entry)=selected(None,direct)?;
 let runtime_directory=entry.paths.runtime_profile_dir.clone();
 let builtin=match (entry.resource_path("host.socket_path"),entry.resource_path("broker.socket_path"),entry.installed_goal()) {
  (Ok(host),Ok(broker),Ok(goal_database))=>Some(contract::BuiltinBindings{host,broker,goal_database,runtime_directory:runtime_directory.clone()}),
  _=>None,
 };
 Ok(contract::Config{runtime_directory:Some(runtime_directory),tool_directory:Some(entry.paths.tool_profile_dir),resources:entry.resources,environment:None,builtin})
}
fn report_default(result: Result<serde_json::Value, String>) -> i32 {
 match result { Ok(value) => deliver(&format!("{value}\n")), Err(error) => {failure_exit(&mrc_setup::Failure::new("setup_failed",false).context("native_message",error),None,None,1,&[])} }
}
fn main(){
 if let Err(code)=mrc_invocation::observation::initialize("mrc-setup",env!("CARGO_PKG_VERSION")){std::process::exit(code);}
 let runtime=match tokio::runtime::Builder::new_multi_thread().enable_all().build(){
  Ok(runtime)=>runtime,Err(error)=>{
   let context=mrc_reporting::Reporter::new("mrc-setup",env!("CARGO_PKG_VERSION")).context(None,None,None);
   let _=context.error("runtime_start_failed","Required asynchronous runtime could not start",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::Failed),false);
   std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});
  }
 };
 runtime.block_on(main_async());
 runtime.shutdown_timeout(std::time::Duration::from_millis(100));
}
async fn main_async() {

 let cli=match Cli::try_parse(){Ok(cli)=>cli,Err(error)if !error.use_stderr()=>{let code=deliver(&error.to_string());std::process::exit(code);},Err(_)=>{let failure=mrc_setup::Failure::new("invalid_cli",false).context("source_exclusion","invalid command-line values may contain credentials; bytes excluded");std::process::exit(failure_exit(&failure,None,None,2,&[]));}};
 let code=match cli.command {
  Some(Command::OrdinaryDefault{environment_config,account,workdir,create})=>{
   match mrc_setup::ordinary::ordinary_default(&environment_config,&account,&workdir,create).await {
    Ok(value)=>deliver(&format!("{value}\n")),Err(f)=>failure_exit(&f,None,None,1,&[]),
   }
  },
  Some(Command::InitProfiles)=>match mrc_setup::runtime::initialize_presets(){
   Ok(())=>0,Err(f)=>failure_exit(&f,None,None,1,&[]),
  },
  Some(Command::EnableOperatorTerminal{environment_config,tool_binary})=>{
   let enabled=(||{
    let config=check_bindings(environment_config.as_deref()).map_err(|e|mrc_setup::Failure::new("input_invalid",false).native(&e))?;
    let binary=match tool_binary {
     Some(b)=>b,None=>std::env::current_exe().map_err(|e|mrc_setup::Failure::new("input_invalid",false).native(&e))?.with_file_name("mrc-tool-terminal"),
    };
    mrc_setup::operator_terminal::enable(&config,&binary)
   })();
   match enabled{Ok(value)=>deliver(&format!("{value}\n")),Err(f)=>failure_exit(&f,None,None,1,&[])}
  },
  Some(Command::CheckRuntime{path,account,config_path})=>{
   match check_bindings(config_path.as_deref()) {
    Ok(bound)=>match setup::check_runtime_report(&path,account.as_deref(),&bound).await {
     Ok(report)=>{let delivered=deliver(&format!("{}\n",report.text));if delivered!=0{delivered}else if report.passed{0}else{1}},
     Err(error)=>failure_exit(&error,None,None,2,&[]),
    },
    Err(error)=>failure_exit(&mrc_setup::Failure::new("input_invalid",false).native(&error),None,None,2,&[]),
   }
  },
  Some(Command::MigrateRuntimeTools{path,tool_directory,tool_name})=>match mrc_setup::migration::split_runtime_tools(&path,&tool_directory,&tool_name){Ok(value)=>deliver(&format!("{value}\n")),Err(failure)=>failure_exit(&failure,None,None,1,&[])},
  Some(Command::DefaultGoal { name, clear, goal_binary, config_path }) => report_default(mrc_setup::defaults::goal_selected(&goal_binary, if clear { Some(None) } else { name.map(Some) },config_path.as_deref()).await),
  Some(Command::Invoke)=>invoke(),
  Some(Command::Describe{..})=>{
   let definition=serde_json::json!({"discovery_version":2,"component":{"role":"setup","id":"mrc-setup","executable":"mrc-setup","version":env!("CARGO_PKG_VERSION"),"description":"Profile resolution and guarded profile publication"},"contracts":[{"owner":"setup","id":"mrc-component","version":1,"invocation":["invoke"],"transport":"stdin-json-line","configuration_location":"request.config","max_input_bytes":contract::MAX_REQUEST,"max_output_bytes":contract::MAX_RESPONSE,"request":contract::request_schema(),"response":contract::response_schema(),"configuration":contract::configuration_schema()}]});
   deliver(&format!("{definition}\n"))
  },
  None=>{deliver("Run mrc-witch for initial setup or recovery. See mrc-setup ordinary-default --help for local configuration.\n")
  },
 };
 std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});
}

fn failure_exit(failure:&mrc_setup::Failure,trace:Option<protocol::TraceId>,id:Option<String>,exit:i32,targets:&[protocol::output::Target])->i32{
 let context=mrc_reporting::Reporter::new("mrc-setup",env!("CARGO_PKG_VERSION")).context(trace,id,None);
 let outcome=if exit==2{protocol::message::ErrorOutcome::Rejected}else if exit==3{protocol::message::ErrorOutcome::DeliveryFailed}else{protocol::message::ErrorOutcome::Failed};
 match failure.emit(&context,Some(outcome)){Ok(report)=>{if let Some(trace)=trace{mrc_setup::publication::Publisher::new(targets,trace,"mrc-setup",mrc_reporting::instance_id()).emit(protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}exit},Err(_)=>3}
}

fn deliver(text:&str)->i32 {match std::io::stdout().lock().write_all(text.as_bytes()) {Ok(())=>0,Err(error)=>failure_exit(&mrc_setup::Failure::new("output_delivery_failed",false).native(&error),None,None,3,&[])}}
