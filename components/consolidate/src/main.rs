//! One explicitly requested operation; diagnostics never contaminate stdout.
mod adapter;
mod delivery;
mod process;
mod framing;
mod core;
mod synthesis_output;
use adapter::Failure;
use mrc_wire_session::consolidate as api;
use protocol::validation::Validate;
use std::io::{BufRead,Read,Write};
use tokio_util::sync::CancellationToken;
fn diagnostic_selected(targets:&[protocol::output::Target],failure:Failure,trace:Option<protocol::TraceId>,id:Option<String>,exit:i32)->i32{
 let exit=if failure.delivery_failed{3}else{exit};
 let context=mrc_reporting::Reporter::new("mrc-consolidate",env!("CARGO_PKG_VERSION")).context(trace,id,None);
 let outcome=if exit==2{protocol::message::ErrorOutcome::Rejected}else if exit==3{protocol::message::ErrorOutcome::DeliveryFailed}else if failure.code=="cancelled"&&!failure.uncertain{protocol::message::ErrorOutcome::Cancelled}else{protocol::message::ErrorOutcome::Failed};
 let result=(||->std::io::Result<()>{
  let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,failure.code,"The requested operation did not complete",failure.facts)?;
  header.outcome=Some(outcome);header.settlement=failure.uncertain.then_some(protocol::message::Settlement::Uncertain);
  if !failure.causes.is_empty(){header.causes=Some(failure.causes);}
  if !failure.dependencies.is_empty(){header.dependencies=Some(failure.dependencies);}
  let report=context.emit(header)?;
  if let Some(trace)=trace{publication::Publisher::new(targets,trace,"mrc-consolidate",mrc_reporting::instance_id()).emit(protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}Ok(())
 })();
 if result.is_ok(){exit}else{3}
}
fn diagnostic(f:Failure,t:Option<protocol::TraceId>,id:Option<String>,exit:i32)->i32{diagnostic_selected(&[],f,t,id,exit)}
fn run()->i32{
 let args=std::env::args().skip(1).collect::<Vec<_>>();
 if args==["describe","--json"] {
  let value=serde_json::json!({"discovery_version":2,"component":{"role":"consolidate","id":"mrc-consolidate","executable":"mrc-consolidate","version":env!("CARGO_PKG_VERSION"),"description":"Explicit bounded synthesis and guarded Understanding publication"},"contracts":[{"id":"mrc-component","version":1,"invocation":["invoke"],"transport":"stdin-json-line","configuration_location":"request.config","max_input_bytes":api::MAX_INPUT,"max_output_bytes":api::MAX_OUTPUT,"request":api::request_schema(),"response":api::response_schema(),"configuration":protocol::schemas::generated::<api::Config>(),"execution":delivery::metadata()}]});
  return match delivery::json(1,&value){Ok(())=>0,Err(error)=>diagnostic(Failure::new("output_delivery_failed").native(&error),None,None,3)};
 }
 if matches!(args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),["--help"|"-h"]){return match writeln!(std::io::stdout().lock(),"usage: mrc-consolidate invoke | describe --json | --help | --version"){Ok(())=>0,Err(error)=>diagnostic(Failure::new("output_delivery_failed").native(&error),None,None,3)};}
 if matches!(args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),["--version"|"-V"]){return match writeln!(std::io::stdout().lock(),"mrc-consolidate {}",env!("CARGO_PKG_VERSION")){Ok(())=>0,Err(error)=>diagnostic(Failure::new("output_delivery_failed").native(&error),None,None,3)};}
 if args!=["invoke"]{return diagnostic(Failure::new("invalid_cli"),None,None,2);}
 let mut bytes=zeroize::Zeroizing::new(Vec::new());
 if let Err(error)=std::io::stdin().lock().take((api::MAX_INPUT+1) as u64).read_until(b'\n',&mut bytes){return diagnostic(Failure::new("input_read_failed").native(&error).at("read_stdin"),None,None,1);}
 if bytes.last()!=Some(&b'\n'){return diagnostic(Failure::new("input_incomplete"),None,None,2);}
 let value=match protocol::codec::decode_value_detailed(&bytes,api::MAX_INPUT){Ok(v)=>v,Err(error)=>{let mut f=Failure::new("input_invalid");f.facts.insert("validation".into(),error.location());return diagnostic(f,None,None,2)}};
 let request=match serde_json::from_value::<api::Request>(value){
  Ok(request)=>{if let Err(error)=request.validate(){return diagnostic(Failure::new("input_invalid").native(&error),None,None,2);}request},
  Err(error)=>{let mut f=Failure::new("input_invalid");f.facts.insert("validation".into(),protocol::codec::DecodeError::Shape(error).location());return diagnostic(f,None,None,2)},
 };
 let trace=Some(request.0.trace_id);let id=request.0.request_id.clone();
 let targets=request.0.output_targets.clone();let delivery_mode=request.0.result_delivery;
 let diagnostic=|f,t,id,exit|diagnostic_selected(&targets,f,t,id,exit);
 let cancel=CancellationToken::new();
 let runtime=match tokio::runtime::Builder::new_current_thread().enable_all().build(){Ok(r)=>r,Err(error)=>return diagnostic(Failure::new("dependency_error").native(&error).at("runtime_start"),trace,id,1)};
 let result=runtime.block_on(async{
  let stop=cancel.clone();let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|error|Failure::new("dependency_error").native(&error).at("signal_registration"))?;
  let signal=tokio::spawn(async move{tokio::select!{_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}stop.cancel();});
  let result=core::consolidate(request,&cancel).await;signal.abort();let _=signal.await;result
 });
 drop(runtime);
 match result {
  Ok(result)=>{
   let receipt=serde_json::json!({"publication_completed":true,"scope_id":result.understanding.scope_id,"revision":result.understanding.revision,"coverage":result.understanding.coverage});
   let publication_failure=|code:&'static str,error:&(dyn std::error::Error+'static),phase:&str|{let mut failure=Failure::new(code).native(error).at(phase);failure.facts.extend(receipt.as_object().unwrap().clone());failure};
   let product=protocol::component::Product{protocol:protocol::component::ComponentProtocol::Component,version:1,trace_id:trace.expect("admitted trace"),request_id:id.clone(),result};
   match protocol::codec::encode(&product,api::MAX_OUTPUT) {
    Ok(mut bytes)=>{let publisher=publication::Publisher::new(&targets,trace.expect("admitted trace"),"mrc-consolidate",mrc_reporting::instance_id());publisher.emit(protocol::output::Kind::Result,&product);if delivery_mode==protocol::output::ResultDelivery::Targets{return 0;}bytes.push(b'\n');match delivery::deliver(1,&bytes){Ok(())=>0,Err(error)=>diagnostic(publication_failure("output_delivery_failed",&error,"deliver_product"),trace,id,3)}},
    Err(error)=>diagnostic(publication_failure("response_limit",&error,"encode_product"),trace,id,1),
   }
  },Err(f)=>diagnostic(f,trace,id,1)
 }
}
fn main(){
 if let Err(code)=mrc_invocation::observation::initialize("mrc-consolidate",env!("CARGO_PKG_VERSION")){std::process::exit(code);}
let code=run();std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});}

mod publication;
