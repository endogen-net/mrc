use crate::store::Store;
use protocol::error_store::*;
use std::{io::{self,Write},path::Path,os::unix::{net::{UnixListener,UnixStream},fs::PermissionsExt},time::Duration};
use serde_json::json;
pub fn native_facts(error:&(dyn std::error::Error+'static))->serde_json::Map<String,serde_json::Value> {
 if let Some(failure)=error.downcast_ref::<mrc_reporting::sqlite::Failure>(){
  let mut facts=failure.facts.clone();facts.extend(native_facts(&failure.native));
  // The archive's stored payload is somebody else's evidence. Never copy it
  // into Error's own failure report. Keep native parameter types and lengths.
  if let Some(bindings)=facts.get_mut("bindings").and_then(serde_json::Value::as_array_mut){for binding in bindings{if let Some(value)=binding.get_mut("binding").and_then(serde_json::Value::as_object_mut){
   if let Some(payload)=value.remove("base64"){value.insert("encoded_bytes".into(),json!(payload.as_str().map(str::len)));value.insert("coverage".into(),json!("stored_payload_excluded"));}
   if value.get("type").and_then(serde_json::Value::as_str)==Some("text"){if let Some(payload)=value.remove("value"){value.insert("bytes".into(),json!(payload.as_str().map(str::len)));value.insert("coverage".into(),json!("stored_payload_excluded"));}}
  }}}
  return facts;
 }
 if let Some(e)=error.downcast_ref::<io::Error>(){return mrc_reporting::io_facts(e);}
 let mut native=json!({"message":error.to_string()});
 if let Some(e)=error.downcast_ref::<rusqlite::Error>(){
  native["library"]=json!("rusqlite");native["variant"]=json!(format!("{e:?}"));
  if let rusqlite::Error::SqliteFailure(code,message)=e {native["primary_code"]=json!(code.extended_code & 255);native["extended_code"]=json!(code.extended_code);native["code"]=json!(format!("{:?}",code.code));if let Some(message)=message{native["sqlite_message"]=json!(message);}}
 }
 json!({"native":native}).as_object().unwrap().clone()
}
fn report_operation(context:&mrc_reporting::Context,error:&(dyn std::error::Error+'static),directory:&Path)->io::Result<String>{
 if let Some(failure)=error.downcast_ref::<crate::store::TransactionFailure>() {
  let mut causes=vec![report_operation(context,failure.primary.as_ref(),directory)?];
  if let Some(error)=&failure.rollback{causes.push(report_operation(context,error,directory)?);}
  let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"archive_transaction_failed","Storage transaction failed",json!({"phase":failure.phase,"rollback_confirmed":failure.rollback_confirmed}).as_object().unwrap().clone())?;header.causes=Some(causes);return Ok(context.emit(header)?.id().into());
 }
 let mut facts=native_facts(error);facts.insert("database_path".into(),json!(directory.join("errors.sqlite")));Ok(context.error("archive_operation_failed","Storage operation failed",facts,None,false)?.id().into())
}
static STOP:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
extern "C" fn stop(_:libc::c_int){STOP.store(true,std::sync::atomic::Ordering::Relaxed);}
pub struct Prepared {
 socket: std::path::PathBuf,
 directory: std::path::PathBuf,
 store: Store,
 listener: UnixListener,
 identity: std::fs::Metadata,
}
pub fn prepare(socket:&Path,directory:&Path,capacity:Option<u64>)->Result<Prepared,Box<dyn std::error::Error+Send+Sync>>{
 protocol::interfaces::runtime_gate::socket(socket)?;
 crate::store::private(socket.parent().ok_or_else(||io::Error::other("socket parent required"))?,true)?;
 let store=Store::open(directory,capacity)?;
 for signal in [libc::SIGINT,libc::SIGTERM,libc::SIGHUP]{if unsafe{libc::signal(signal,stop as *const () as libc::sighandler_t)}==libc::SIG_ERR{return Err(io::Error::last_os_error().into());}}
 // Never unlink an existing path or a replacement owned by somebody else.
 let listener=mrc_invocation::unix_socket::bind(socket,|p|UnixListener::bind(p))?;let identity=std::fs::symlink_metadata(socket)?;
 let setup=(||->io::Result<()>{std::fs::set_permissions(socket,std::fs::Permissions::from_mode(0o600))?;listener.set_nonblocking(true)})();
 if let Err(error)=setup {
  // Keep the primary failure if cleanup also fails; both are observable.
  if let Err(cleanup)=remove_owned(socket,&identity){let context=mrc_reporting::Reporter::new("mrc-error",env!("CARGO_PKG_VERSION")).context(None,None,None);let _=context.error("archive_socket_cleanup_failed","Startup listener cleanup failed",mrc_reporting::io_facts(&cleanup),None,false);}
  return Err(error.into());
 }
 Ok(Prepared{socket:socket.into(),directory:directory.into(),store,listener,identity})
}
pub fn serve_prepared(prepared:Prepared)->Result<(),Box<dyn std::error::Error+Send+Sync>>{
 let Prepared{socket,directory,mut store,listener,identity}=prepared;
 let socket=socket.as_path();let directory=directory.as_path();
 let result=(||->Result<(),Box<dyn std::error::Error+Send+Sync>>{
  while !STOP.load(std::sync::atomic::Ordering::Relaxed){match listener.accept(){
   Ok((stream,_))=>{if let Err(error)=exchange(stream,&mut store,directory){let context=mrc_reporting::Reporter::new("mrc-error",env!("CARGO_PKG_VERSION")).context(None,None,Some("exchange".into()));let _=context.error("archive_transport_failed","Storage exchange failed",mrc_reporting::io_facts(&error),None,false);}},
   Err(error)if error.kind()==io::ErrorKind::WouldBlock=>std::thread::sleep(Duration::from_millis(10)),
   Err(error)if error.kind()==io::ErrorKind::Interrupted=>{},Err(error)=>return Err(error.into()),
  }}Ok(())
 })();drop(listener);
 let context=mrc_reporting::Reporter::new("mrc-error",env!("CARGO_PKG_VERSION")).context(None,None,Some("shutdown".into()));
 // Report each independent error before choosing the terminal consequence.
 let mut failed=false;
 if let Err(error)=&result{let _=report_operation(&context,error.as_ref(),directory);failed=true;}
 let cleanup=remove_owned(socket,&identity);
 if let Err(error)=cleanup{let mut facts=mrc_reporting::io_facts(&error);facts.insert("socket_path".into(),json!(socket));let _=context.error("archive_socket_cleanup_failed","Owned storage listener cleanup failed",facts,None,false);failed=true;}
 if let Err(error)=store.close(){let _=report_operation(&context,error.as_ref(),directory);failed=true;}
 if failed{Err(io::Error::other("storage service ended with reported operation or cleanup failures").into())}else{Ok(())}
}

fn remove_owned(socket:&Path,identity:&std::fs::Metadata)->io::Result<()> {
 use std::os::unix::fs::MetadataExt;
 let current=std::fs::symlink_metadata(socket)?;
 if current.dev()!=identity.dev()||current.ino()!=identity.ino(){return Err(io::Error::other("socket identity changed; replacement left untouched"));}
 std::fs::remove_file(socket)
}

fn exchange(mut stream:UnixStream,store:&mut Store,directory:&Path)->io::Result<()>{
 stream.set_read_timeout(Some(Duration::from_secs(5)))?;stream.set_write_timeout(Some(Duration::from_secs(5)))?;
 let bytes=mrc_invocation::archive::read_frame(&mut stream,REQUEST_BYTES)?;
 let request:Request=protocol::codec::decode(&bytes,REQUEST_BYTES).map_err(io::Error::other)?;
 let reply=match store.execute(&request){
  Ok(result)=>Reply::Ok{protocol:Protocol::Store,version:1,request_id:request.request_id,result},
  Err(e)=>{let ctx=mrc_reporting::Reporter::new("mrc-error",env!("CARGO_PKG_VERSION")).context(None,Some(request.request_id.clone()),Some(request.operation.name().into()));
   let report_id=report_operation(&ctx,e.as_ref(),directory)?;
   Reply::Error{protocol:Protocol::Store,version:1,request_id:request.request_id,error:Refusal{code:refusal_code(e.as_ref()).into(),report_id:Some(report_id)}}
  }
 };
 let mut bytes=protocol::codec::encode(&reply,REPLY_BYTES-1).map_err(io::Error::other)?;bytes.push(b'\n');stream.write_all(&bytes)
}

fn refusal_code(error:&(dyn std::error::Error+'static))->&'static str{
 if let Some(failure)=error.downcast_ref::<crate::store::TransactionFailure>(){return refusal_code(failure.primary.as_ref());}
 match error.to_string().as_str(){"capacity_exceeded"=>"capacity_exceeded","append_conflict"=>"append_conflict","append_gap"=>"append_gap","descriptor_conflict"=>"descriptor_conflict","not_retained"=>"not_retained","report_identity_conflict"=>"report_identity_conflict",_=>"storage_operation_failed"}
}

#[cfg(test)]
mod stream_tests {
 use super::*;use std::{io::{Read,Write},sync::{Arc,Mutex}};use base64::Engine;
 fn exchange_pair(store:Arc<Mutex<Store>>,request:Request,disconnect:bool)->Option<Reply>{
  let(mut client,server)=UnixStream::pair().unwrap();client.set_read_timeout(Some(Duration::from_secs(6))).unwrap();
  let worker=std::thread::spawn(move||exchange(server,&mut store.lock().unwrap(),Path::new("/synthetic/archive")));
  let mut bytes=protocol::codec::encode(&request,REQUEST_BYTES-1).unwrap();bytes.push(b'\n');
  // Partial writes exercise the actual stream framing, not Store::execute alone.
  for part in bytes.chunks(7){client.write_all(part).unwrap();}
  if disconnect{drop(client);assert!(worker.join().unwrap().is_err());return None;}
  let bytes=mrc_invocation::archive::read_frame(&mut client,REPLY_BYTES).unwrap();let reply=protocol::codec::decode(&bytes,REPLY_BYTES).unwrap();
  assert!(worker.join().unwrap().is_ok());Some(reply)
 }
 fn request(op:&str,input:serde_json::Value)->Request{Request::new(mrc_reporting::fresh_id(),op,input).unwrap()}
 fn result(reply:Option<Reply>)->serde_json::Value{match reply.unwrap(){Reply::Ok{result,..}=>result,other=>panic!("{other:?}")}}
 #[test]
 fn ping_is_a_non_mutating_correlated_stream_exchange(){
  let store=Arc::new(Mutex::new(Store::memory().unwrap()));
  let reply=result(exchange_pair(store.clone(),request("ping",json!({})),false));
  assert_eq!(reply,json!({"ready":true}));
  assert!(result(exchange_pair(store,request("list",json!({})),false))["reports"].as_array().unwrap().is_empty());
 }
 #[test]
 fn connected_unix_stream_retains_committed_prefix_when_acknowledgement_is_lost(){
  let store=Arc::new(Mutex::new(Store::memory().unwrap()));let id=mrc_reporting::fresh_id();
  let raw=b"\xffnot an MRC frame\npartial";
  let append=json!({"observation_id":id,"offset":0,"descriptor":{"observer":{"component":"test","instance_id":mrc_reporting::fresh_id()},"boundary_kind":"mrc_process","expected":{}},"data_base64":base64::engine::general_purpose::STANDARD.encode(raw)});
  exchange_pair(store.clone(),request("append",append.clone()),true);
  // Explicit resubmission is a caller action, never an implicit archive retry.
  let retry=result(exchange_pair(store.clone(),request("append",append.clone()),false));assert_eq!(retry["durable_through"],raw.len());
  let mut conflict=append;conflict["data_base64"]=json!(base64::engine::general_purpose::STANDARD.encode(b"different"));
  match exchange_pair(store.clone(),request("append",conflict),false).unwrap(){Reply::Error{error,..}=>assert_eq!(error.code,"append_conflict"),other=>panic!("{other:?}")}
  let bytes=result(exchange_pair(store.clone(),request("read_raw",json!({"observation_id":id,"offset":0,"length":100})),false));
  assert_eq!(base64::engine::general_purpose::STANDARD.decode(bytes["data_base64"].as_str().unwrap()).unwrap(),raw);
  let metadata=result(exchange_pair(store,request("get_observation",json!({"observation_id":id})),false));assert!(metadata["settlement"].is_null());
 }
 #[test]
 fn incomplete_request_disconnect_does_not_commit_or_invent_correlation(){
  let store=Arc::new(Mutex::new(Store::memory().unwrap()));let cloned=store.clone();let(mut client,server)=UnixStream::pair().unwrap();
  let worker=std::thread::spawn(move||exchange(server,&mut cloned.lock().unwrap(),Path::new("/synthetic/archive")));
  client.write_all(b"{\"request_id\":\"untrusted").unwrap();client.shutdown(std::net::Shutdown::Write).unwrap();
  let mut reply=Vec::new();client.read_to_end(&mut reply).unwrap();assert!(reply.is_empty());assert_eq!(worker.join().unwrap().unwrap_err().kind(),io::ErrorKind::UnexpectedEof);
  assert!(result(exchange_pair(store,request("list",json!({})),false))["reports"].as_array().unwrap().is_empty());
 }
}
