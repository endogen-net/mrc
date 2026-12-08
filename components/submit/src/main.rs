//! One-shot preparation followed by process replacement; never a Run supervisor.
mod adapter;
mod delivery;
mod process;
mod framing;
mod prepare;
mod operator_terminal;
mod history;
mod queue;
mod output_routes;
mod gate_routes;
mod control_routes;
mod tools;
mod error_path;
use adapter::Failure;
use protocol::{interfaces::submit as api,validation::Validate};
use std::io::{BufRead,Read,Write,Seek};
use tokio_util::sync::CancellationToken;
fn diagnostic_selected(_boundary:&mut error_path::Boundary,targets:&[protocol::output::Target],failure:Failure,trace:Option<protocol::TraceId>,id:Option<String>,exit:i32)->i32{
 let exit=if failure.delivery_failed{3}else{exit};
 let operation=failure.facts.get("operation").and_then(serde_json::Value::as_str).map(str::to_owned);
 let message=failure.facts.get("reason").and_then(serde_json::Value::as_str).unwrap_or("The requested operation did not complete").to_owned();
 let context=mrc_reporting::Reporter::new("mrc-submit",env!("CARGO_PKG_VERSION")).context(trace,id,operation);
 let outcome=if exit==2{protocol::message::ErrorOutcome::Rejected}else if exit==3{protocol::message::ErrorOutcome::DeliveryFailed}else if failure.code=="cancelled"&&!failure.uncertain{protocol::message::ErrorOutcome::Cancelled}else{protocol::message::ErrorOutcome::Failed};
 let result=(||->std::io::Result<()>{
  let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,failure.code,message,{let mut facts=failure.facts;if let Some(details)=failure.details.and_then(|v|v.as_object().cloned()){facts.extend(details);}facts})?;
  header.outcome=Some(outcome);header.settlement=failure.uncertain.then_some(protocol::message::Settlement::Uncertain);
  if !failure.causes.is_empty(){header.causes=Some(failure.causes);}
  if !failure.dependencies.is_empty(){header.dependencies=Some(failure.dependencies);}
  let report=context.emit(header)?;
  if let Some(trace)=trace{publication::Publisher::new(targets,trace,"mrc-submit",mrc_reporting::instance_id()).emit(protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}Ok(())
 })();
 if result.is_ok(){exit}else{3}
}
fn replace(prepared:prepare::Prepared,cancel:&CancellationToken)->Result<(),Failure>{
 use std::{os::{fd::FromRawFd,unix::process::CommandExt},process::Stdio};
 let mut bytes=zeroize::Zeroizing::new(serde_json::to_vec(&prepared.request).map_err(|error|Failure::new("input_invalid").native(&error))?);
 if bytes.len()>api::MAX_REQUEST{return Err(Failure::new("input_limit"));}bytes.push(b'\n');
 let fd=unsafe{libc::memfd_create(c"mrc-request".as_ptr(),libc::MFD_CLOEXEC)};
 if fd<0{return Err(Failure::new("input_read_failed").native(&std::io::Error::last_os_error()).at("memfd_create"));}
 let mut file=unsafe{std::fs::File::from_raw_fd(fd)};
 file.write_all(&bytes).and_then(|_|file.rewind()).map_err(|error|Failure::new("input_read_failed").native(&error).at("prepare_exec_stdin"))?;
 if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}
 let mut command=mrc_invocation::command_selected(&prepared.endpoint.command,&prepared.endpoint.args,prepared.endpoint.ssh.as_ref(),prepared.cwd.as_deref().map(std::path::Path::new),&prepared.retention).map_err(|error|Failure::new("input_invalid").native(&std::io::Error::other(error)).at("prepare_command"))?;if prepared.endpoint.ssh.is_none(){prepared.retention.configure_local(&mut command);}command.stdin(Stdio::from(file));
 // No preparation child remains. Default signal behavior closes the small
 // transition after the async signal task is gone; exec preserves PID/group.
 unsafe{
  for signal in [libc::SIGINT,libc::SIGTERM]{if libc::signal(signal,libc::SIG_DFL)==libc::SIG_ERR{return Err(Failure::new("dependency_error").native(&std::io::Error::last_os_error()).at("restore_signal"));}}
 }
 signal_mask(libc::SIG_UNBLOCK)?;
 let error=command.exec();Err(Failure::new("endpoint_spawn_failed").native(&error).at("exec"))
}
fn signal_mask(how:i32)->Result<(),Failure>{
 unsafe{let mut mask=std::mem::zeroed();libc::sigemptyset(&mut mask);libc::sigaddset(&mut mask,libc::SIGINT);libc::sigaddset(&mut mask,libc::SIGTERM);
  let error=libc::pthread_sigmask(how,&mask,std::ptr::null_mut());
  if error!=0{return Err(Failure::new("dependency_error").native(&std::io::Error::from_raw_os_error(error)).at("signal_mask"));}
 }Ok(())
}

fn preparation_failure(boundary:&mut error_path::Boundary,targets:&[protocol::output::Target],f:Failure,t:Option<protocol::TraceId>,id:Option<String>,exit:i32)->i32{
 boundary.failure(&f);
 diagnostic_selected(boundary,targets,f,t,id,exit)
}
fn run(boundary:&mut error_path::Boundary)->i32{
 let args=std::env::args().skip(1).collect::<Vec<_>>();
 if args==["describe","--json"] {
  let mut value=serde_json::json!({"discovery_version":2,"component":{"role":"submit","id":"mrc-submit","executable":"mrc-submit","version":env!("CARGO_PKG_VERSION"),"description":"Resolve a selected package once, then replace this process with Run or Consolidate"},"contracts":[{"owner":"submit","id":"mrc-component","version":1,"invocation":["invoke"],"transport":"stdin-json-line","configuration_location":"request.config","max_input_bytes":api::MAX_REQUEST,"max_output_bytes":protocol::interfaces::run::OUTPUT_LIMIT,"request":api::request_schema(),"response":api::response_schema(),"configuration":protocol::schemas::generated::<api::Config>(),"execution":delivery::metadata()}]});
  let mut request=protocol::schemas::generated::<protocol::interfaces::submit_queue::Request>();
  request["properties"]["operation"]["const"]=serde_json::json!("queue");
  request["properties"]["input"]["description"]=serde_json::json!("Prepare existing queued edits, graceful stop, interrupted continuation and recording acknowledgement through their owners. No automatic replay.");
  value["contracts"].as_array_mut().unwrap().push(serde_json::json!({"owner":"submit","id":"queue","version":1,"invocation":["invoke"],"transport":"json-lines","configuration_location":"config",
   "max_input_bytes":api::MAX_REQUEST,"max_output_bytes":protocol::interfaces::host::MAX_RESPONSE,"request":request,"configuration":protocol::schemas::generated::<protocol::interfaces::submit_queue::Config>(),
   "response":protocol::schemas::generated::<protocol::component::Product<protocol::interfaces::host::QueueStatus>>(),"execution":delivery::metadata()}));
  return match delivery::json(1,&value){Ok(())=>0,Err(error)=>preparation_failure(boundary,&[],Failure::new("output_delivery_failed").native(&error),None,None,3)};
 }
 if matches!(args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),["--help"|"-h"]){return match writeln!(std::io::stdout().lock(),"usage: mrc-submit invoke | describe --json | --help | --version"){Ok(())=>0,Err(error)=>preparation_failure(boundary,&[],Failure::new("output_delivery_failed").native(&error),None,None,3)};}
 if matches!(args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),["--version"|"-V"]){return match writeln!(std::io::stdout().lock(),"mrc-submit {}",env!("CARGO_PKG_VERSION")){Ok(())=>0,Err(error)=>preparation_failure(boundary,&[],Failure::new("output_delivery_failed").native(&error),None,None,3)};}
 let handoff=match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(){
  ["invoke"]=>None,
  ["invoke","--retention-handoff=local"]=>Some(false),
  ["invoke","--retention-handoff=remote"]=>Some(true),
  _=>return preparation_failure(boundary,&[],Failure::new("invalid_cli"),None,None,2),
 };
 boundary.handoff=handoff;
 let mut bytes=zeroize::Zeroizing::new(Vec::new());
 if let Err(error)=std::io::stdin().lock().take((api::MAX_REQUEST+1) as u64).read_until(b'\n',&mut bytes){return preparation_failure(boundary,&[],Failure::new("input_read_failed").native(&error).at("read_stdin"),None,None,1);}
 if bytes.last()!=Some(&b'\n'){return preparation_failure(boundary,&[],Failure::new("input_incomplete"),None,None,2);}
 let value=match protocol::codec::decode_value_detailed(&bytes,api::MAX_REQUEST){Ok(v)=>v,Err(error)=>{let mut f=Failure::new("input_invalid");f.facts.insert("validation".into(),error.location());return preparation_failure(boundary,&[],f,None,None,2)}};
 if value["operation"]=="queue"{return queue::entry(value,boundary);}
 let request=match serde_json::from_value::<api::Request>(value){
  Ok(request)=>{if let Err(error)=request.validate(){return preparation_failure(boundary,&[],Failure::new("input_invalid").native(&error),None,None,2);}request},
  Err(error)=>{let mut f=Failure::new("input_invalid");f.facts.insert("validation".into(),protocol::codec::DecodeError::Shape(error).location());return preparation_failure(boundary,&[],f,None,None,2)},
 };
 let trace=Some(request.0.trace_id);let id=request.0.request_id.clone();
 let targets=request.0.output_targets.clone();
 let operation=request.0.operation.clone();
 let goal=match &request.0.input.selection{api::Selection::Goal{goal,..}=>Some(serde_json::json!(goal)),_=>None};
 // Only admitted input establishes correlation; never copy prompts or configs.
 let failed=|boundary:&mut error_path::Boundary,mut failure:Failure|{
  failure.facts.insert("operation".into(),operation.clone().into());
  if let Some(goal)=&goal{failure.facts.insert("goal".into(),goal.clone());}
  preparation_failure(boundary,&targets,failure,trace,id.clone(),1)
 };
 boundary.preparing(request.0.trace_id);
 let cancel=CancellationToken::new();
 let runtime=match tokio::runtime::Builder::new_current_thread().enable_all().build(){Ok(r)=>r,Err(error)=>return failed(boundary,Failure::new("dependency_error").native(&error).at("runtime_start"))};
 let prepared=runtime.block_on(async{
  let stop=cancel.clone();let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|error|Failure::new("dependency_error").native(&error).at("signal_registration"))?;
  let signal=tokio::spawn(async move{tokio::select!{_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}stop.cancel();});
  let result=prepare::prepare(request,&cancel,boundary).await;
  signal_mask(libc::SIG_BLOCK)?;
  signal.abort();let _=signal.await;result
 });
 drop(runtime);
 if let Ok(Some(p))=&prepared && let Some(trace)=trace {
  let publisher=publication::Publisher::new(&targets,trace,"mrc-submit",mrc_reporting::instance_id());
  publisher.emit_surface(protocol::output::Kind::Lifecycle,"preparation.completed",&api::PreparationCompleted{
   operation:p.request["operation"].as_str().unwrap_or_default().into(),turn_number:p.turn_number,
  });
 }
 match prepared {Ok(None)=>0,Ok(Some(p))=>match replace(p,&cancel){Ok(())=>unreachable!("exec success does not return"),Err(f)=>failed(boundary,f)},Err(f)=>failed(boundary,f)}
}
fn main(){
 let journal=mrc_emergency::Journal::from_environment(mrc_emergency::Entry::MrcSubmit,env!("CARGO_PKG_VERSION"));
 let mut boundary=error_path::Boundary::new(journal);
let code=run(&mut boundary);std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});}

mod publication;
