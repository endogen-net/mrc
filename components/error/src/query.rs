//! One-shot query boundary. The archive service remains the only database owner.
use protocol::{error_store as api,validation::Validate};
use serde_json::{Value,json};
use std::io;
pub const PRODUCT_BYTES:usize=api::REPLY_BYTES+4096;
pub fn validate(request:&protocol::component::Request<Value,api::QueryConfig>)->Result<(),protocol::validation::Invalid>{
 request.validate()?;request.config.validate()?;
 if !api::is_query(&request.operation){return Err(protocol::validation::Invalid("query operation required"));}
 let storage=api::Request::new("00000000-0000-4000-8000-000000000000".into(),&request.operation,request.input.clone()).map_err(|_|protocol::validation::Invalid("invalid query input"))?;storage.validate()
}
pub fn discovery()->protocol::Discovery {
 use protocol::execution::*;
 protocol::Discovery {live_interfaces: vec![], discovery_version:2,component:protocol::Component{role:None,id:"mrc-error".into(),executable:"mrc-error".into(),version:env!("CARGO_PKG_VERSION").into(),description:"Independent original error evidence retention and incremental retrieval".into()},contracts:vec![
  protocol::Contract {owner: Some("error".into()), id:"mrc-component".into(),version:1,invocation:vec!["invoke".into()],transport:"stdin-json-line".into(),max_input_bytes:api::REQUEST_BYTES as u64,max_output_bytes:Some(PRODUCT_BYTES as u64),request:api::query_request_schema(),configuration:protocol::schemas::generated::<api::QueryConfig>(),configuration_location:"request.config".into(),response:Some(api::query_response_schema()),execution:Some(ExecutionContract{requests_per_process:1,exits:Exits{success:0,production_failure:1,input_rejection:2,delivery_failure:3},messages:ReportStream::new(),observations:None,budgets:Budgets{required_delivery_ms:5000,cleanup_ms:None,optional_connect_ms:0,optional_write_ms:200,optional_buffer_bytes:(protocol::output::MAX_RECORD+65536)as u64,lifecycle:json!({"queries":"one read-only query; no retry or database access in the client","delivery":"five-second stdout no-progress deadline; Error stderr follows the common reporting deadline"})}})},
  protocol::Contract {owner: Some("error".into()), id:"mrc-error-store".into(),version:1,invocation:vec!["serve".into()],transport:"unix-ndjson".into(),max_input_bytes:api::REQUEST_BYTES as u64,max_output_bytes:Some(api::REPLY_BYTES as u64),request:protocol::schemas::generated::<api::Request>(),configuration:json!({"type":"object","description":"Explicit serve --socket and --directory; optional --capacity-bytes limits retained raw payload"}),configuration_location:"CLI arguments".into(),response:Some({let mut schema=protocol::schemas::generated::<api::Reply>();schema["x-mrc-operation-results"]=api::query_result_schemas();schema}),execution:None}
 ]}
}
/// Required stdout is bounded and cannot stall shutdown indefinitely.
pub fn write_json(value:&Value)->io::Result<()> {
 let mut bytes=serde_json::to_vec(value)?;
 if bytes.len()>PRODUCT_BYTES{return Err(io::Error::new(io::ErrorKind::InvalidData,"query product exceeds bound"));}bytes.push(b'\n');
 let fd=libc::STDOUT_FILENO;let flags=unsafe{libc::fcntl(fd,libc::F_GETFL)};
 if flags<0||unsafe{libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK)}<0{return Err(io::Error::last_os_error());}
 let result=(||{let mut offset=0;let mut progress=std::time::Instant::now();while offset<bytes.len(){
  let n=unsafe{libc::write(fd,bytes[offset..].as_ptr().cast(),bytes.len()-offset)};
  if n>0{offset+=n as usize;progress=std::time::Instant::now();continue;}
  if n==0{return Err(io::Error::new(io::ErrorKind::WriteZero,"stdout write returned zero"));}
  let error=io::Error::last_os_error();if !matches!(error.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted){return Err(error);}
  if progress.elapsed()>=std::time::Duration::from_secs(5){return Err(io::Error::new(io::ErrorKind::TimedOut,"stdout made no progress for five seconds"));}
  let mut poll=libc::pollfd{fd,events:libc::POLLOUT,revents:0};if unsafe{libc::poll(&mut poll,1,20)}<0{let error=io::Error::last_os_error();if error.kind()!=io::ErrorKind::Interrupted{return Err(error);}}
 }Ok(())})();let restore=unsafe{libc::fcntl(fd,libc::F_SETFL,flags)};if restore<0&&result.is_ok(){return Err(io::Error::last_os_error());}result
}
