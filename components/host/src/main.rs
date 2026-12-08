use clap::Parser;
#[derive(Parser)]
#[command(name="mrcd",about="Compose registered outputs and supervise submitted activities")]
struct Options {
 /// Durable unit/session ordering store. Omission preserves the existing socket-adjacent store.
 #[arg(long)] units_path:Option<std::path::PathBuf>,
 #[arg(long)] socket:std::path::PathBuf,
 #[arg(long,default_value_t=4)] max_active:usize,
 /// Explicit database binding for the independent mrc-queue owner. Omit to run without Queue.
 #[arg(long)] queue_database:Option<std::path::PathBuf>,
 /// Mailbox service executable. Omission uses MRC_MAILBOX_BIN, then mrc-mailbox on PATH.
 #[arg(long)] mailbox_bin:Option<std::path::PathBuf>,
}
fn terminal(code:&str,error:impl std::error::Error+'static,outcome:protocol::message::ErrorOutcome)->i32 {
 let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(None,None,None);
 let reported=context.error(code,"Host service could not complete",mrc_reporting::native_facts(&error),Some(outcome),false);
 if reported.is_err()||mrc_reporting::delivery_failed()||outcome==protocol::message::ErrorOutcome::DeliveryFailed{3}else if outcome==protocol::message::ErrorOutcome::Rejected{2}else{1}
}
// Only explicit startup sites call this. Never attach it to generic failure reporting.
fn startup_emergency(journal:&mut mrc_emergency::Journal,code:&str,facts:serde_json::Map<String,serde_json::Value>){
 journal.record_or_stderr(mrc_emergency::Phase::Startup,code,None,facts);
}
fn main(){
 let mut emergency=mrc_emergency::Journal::from_environment(mrc_emergency::Entry::Mrcd,env!("CARGO_PKG_VERSION"));
 if let Err(code)=mrc_invocation::observation::initialize("mrcd",env!("CARGO_PKG_VERSION")){
  // Initialization already resolved and cached this error; preserve its native facts.
  let error=mrc_invocation::observation::RetentionSelection::from_env().err().expect("failed observer initialization");
  startup_emergency(&mut emergency,"observer_configuration_failed",mrc_reporting::io_facts(&error));
  std::process::exit(code);
 }
 let runtime=match tokio::runtime::Builder::new_multi_thread().enable_all().build(){
  Ok(runtime)=>runtime,Err(error)=>{
   let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(None,None,None);
   startup_emergency(&mut emergency,"runtime_start_failed",mrc_reporting::io_facts(&error));
   let _=context.error("runtime_start_failed","Required asynchronous runtime could not start",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::Failed),false);
   std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});
  }
 };
 runtime.block_on(main_async(&mut emergency));
 runtime.shutdown_timeout(std::time::Duration::from_millis(100));
}
async fn main_async(emergency:&mut mrc_emergency::Journal){

 mrc_reporting::instance_id();
 if std::env::args().skip(1).collect::<Vec<_>>()==["describe","--json"] {
  let value=serde_json::json!({"service":"mrcd","protocol":"mrc-host","version":protocol::interfaces::host::VERSION,"request":protocol::schemas::generated::<protocol::interfaces::host::Request>(),"response":protocol::schemas::generated::<protocol::interfaces::host::Response>(),"output":"none; direct producer connections","registration":"live owner presence covers socket-keyed registrations; expiry/release withdraws owned set"});
  use std::io::Write;
  if let Err(error)=writeln!(std::io::stdout().lock(),"{value}"){std::process::exit(terminal("output_delivery_failed",error,protocol::message::ErrorOutcome::DeliveryFailed));}return;
 }
 let options=match Options::try_parse(){Ok(options)=>options,Err(error)=>{
  if matches!(error.kind(),clap::error::ErrorKind::DisplayHelp|clap::error::ErrorKind::DisplayVersion){
   use std::io::Write;if let Err(error)=write!(std::io::stdout().lock(),"{error}"){std::process::exit(terminal("output_delivery_failed",error,protocol::message::ErrorOutcome::DeliveryFailed));}return;
  }
  startup_emergency(emergency,"invalid_cli",serde_json::json!({"source_exclusion":"Invalid argument values may contain credentials; not echoed","clap_kind":format!("{:?}",error.kind())}).as_object().expect("facts").clone());
  std::process::exit(terminal("invalid_cli",std::io::Error::new(std::io::ErrorKind::InvalidInput,"Invalid Host command line; argument bytes excluded"),protocol::message::ErrorOutcome::Rejected));
 }};
 let queue_database=options.queue_database.as_deref();
 let prepared=match mrc_host::service::prepare_with_units(&options.socket,options.max_active,queue_database,options.mailbox_bin.as_deref(),options.units_path.as_deref()){
  Ok(prepared)=>prepared,
  Err(error)=>{
   let mut facts=mrc_reporting::io_facts(&error);
   facts.insert("socket".into(),serde_json::json!(options.socket));
   facts.insert("queue_database".into(),serde_json::json!(queue_database));
   startup_emergency(emergency,"listener_start_failed",facts);
   std::process::exit(terminal("service_failed",error,protocol::message::ErrorOutcome::Failed));
  }
 };
 if let Err(error)=mrc_host::service::serve_prepared(prepared).await {std::process::exit(terminal("service_failed",error,protocol::message::ErrorOutcome::Failed));}
 if mrc_reporting::delivery_failed(){std::process::exit(3);}
}
