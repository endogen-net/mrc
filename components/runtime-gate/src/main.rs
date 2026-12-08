//! Registered local invocation service, independent of execution/model policy.
mod process;
mod control;
mod ssh;
mod socket;
#[cfg(test)]
mod failure_tests;
use protocol::interfaces::runtime_gate::*;
use std::{io,path::Path,sync::Arc,time::Duration,os::{fd::AsRawFd,unix::fs::{MetadataExt,OpenOptionsExt}}};
use tokio::{io::{AsyncBufReadExt,AsyncWriteExt,BufReader},net::UnixStream,sync::Semaphore,task::JoinSet};
use tokio_util::sync::CancellationToken;
/// Service failures are observations; an RPC does not terminate the daemon.
fn report(context:&mrc_reporting::Context,code:&str,error:&io::Error,dependency:Option<protocol::report::ObservationRef>)->io::Result<String> {
    let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,code,"Runtime boundary failed",mrc_reporting::io_facts(error))?;
    header.dependencies=dependency.map(|r|vec![r]);
    Ok(context.emit(header)?.id().into())
}
pub(crate) fn failure(call:&Request,code:&str,uncertain:bool,error:&io::Error,dependency:Option<protocol::report::ObservationRef>)->Reply {
    failure_after(call,None,code,uncertain,error,dependency)
}
pub(crate) fn failure_after(call:&Request,previous:Option<&Failure>,code:&str,uncertain:bool,error:&io::Error,dependency:Option<protocol::report::ObservationRef>)->Reply {
    let context=mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(Some(call.request.trace_id),Some(call.id.clone()),Some(call.request.operation.clone()));
    failure_report(&context,call.id.clone(),previous,code,uncertain,error,dependency)
}
fn failure_report(context:&mrc_reporting::Context,id:String,previous:Option<&Failure>,code:&str,uncertain:bool,error:&io::Error,dependency:Option<protocol::report::ObservationRef>)->Reply {
    let mut reply=Reply::failed(id,code,uncertain);
    let emitted=(||->io::Result<String>{
        let mut facts=mrc_reporting::io_facts(error);
        if uncertain {facts.insert("effects_uncertain".into(),serde_json::json!(true));}
        let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,code,"Runtime boundary failed",facts)?;
        header.dependencies=dependency.map(|r|vec![r]);
        header.causes=previous.and_then(|p|p.report_id.as_ref()).map(|id|vec![id.clone()]);
        Ok(context.emit(header)?.id().into())
    })();
    // Keep the primary boundary outcome. The latest report links backwards through
    // every additional failure, so callers can retrieve all native causes.
    if let Some(previous)=previous {
        reply.failure=Some(previous.clone());
        reply.failure.as_mut().unwrap().effects_uncertain|=uncertain;
    }
    match emitted {
        Ok(id)=>reply.failure.as_mut().unwrap().report_id=Some(id),
        Err(_)=>{REPORT_DELIVERY_FAILED.store(true,std::sync::atomic::Ordering::Relaxed);},
    }
    reply
}

// Shutdown always attempts the remaining cleanup. Report each native failure,
// but never replace the error that originally ended the service.
fn cleanup_failure(context:&mrc_reporting::Context,failure:&mut Option<io::Error>,code:&str,error:io::Error) {
    if report(context,code,&error,None).is_err(){REPORT_DELIVERY_FAILED.store(true,std::sync::atomic::Ordering::Relaxed);}
    if failure.is_none(){*failure=Some(error);}
}

static REPORT_DELIVERY_FAILED:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
fn uncorrelated(code:&str,error:&io::Error) {
    let context=mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(None,None,None);
    if report(&context,code,error,None).is_err(){REPORT_DELIVERY_FAILED.store(true,std::sync::atomic::Ordering::Relaxed);}
}
async fn frame<R:tokio::io::AsyncBufRead+Unpin>(r:&mut R)->io::Result<Vec<u8>>{
    let mut b=Vec::new();
    loop{let buf=r.fill_buf().await?;if buf.is_empty(){return Err(io::Error::other("truncated frame"));}
        let n=buf.iter().position(|b|*b==b'\n').map(|n|n+1);let len=n.unwrap_or(buf.len());
        if b.len()+len>REQUEST_BYTES{return Err(io::Error::other("frame limit"));}
        b.extend_from_slice(&buf[..len]);r.consume(len);if n.is_some(){return Ok(b);}}
}
async fn client(stream:UnixStream,config:Arc<Config>,shutdown:CancellationToken){
    let mut stream=BufReader::new(stream);
    let bytes=tokio::select!{_ = shutdown.cancelled()=>return,r=tokio::time::timeout(Duration::from_secs(IO_SECONDS),frame(&mut stream))=>match r{Ok(Ok(b))=>b,Ok(Err(e))=>{uncorrelated("request_read_failed",&e);return},Err(e)=>{uncorrelated("request_read_failed",&io::Error::new(io::ErrorKind::TimedOut,e));return}}};
    // The invocation socket accepts only the read-only control ping, never provisioning.
    if let Some(reply)=ping_reply(&bytes) {
        let mut raw=protocol::codec::encode(&reply,CONTROL_BYTES).expect("ping reply");raw.push(b'\n');
        if let Err(error)=match tokio::time::timeout(Duration::from_secs(IO_SECONDS),stream.get_mut().write_all(&raw)).await {
            Ok(result)=>result,Err(error)=>Err(io::Error::new(io::ErrorKind::TimedOut,error)),
        } {uncorrelated("reply_delivery_failed",&error);}
        return;
    }
    let call:Request=match protocol::codec::decode(&bytes,REQUEST_BYTES){Ok(c)=>c,Err(e)=>{uncorrelated("request_invalid",&io::Error::new(io::ErrorKind::InvalidData,e));return}};
    let context=mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(Some(call.request.trace_id),Some(call.id.clone()),Some(call.request.operation.clone()));
    let instance=mrc_reporting::instance_id();
    let publisher=mrc_output::Publisher::new(&call.request.output_targets,call.request.trace_id,"mrc-runtime-gate",&instance);
    publisher.emit_surface(protocol::output::Kind::Data,"invocation.started",&serde_json::json!({"id":call.id,"target":call.target}));
    let reply=if !stream.buffer().is_empty(){failure(&call,"extra_input",false,&io::Error::new(io::ErrorKind::InvalidData,"extra bytes after request frame"),None)}
    else if let Err(error)=config.admit_timeout(call.timeout_seconds) {
        failure(&call,"timeout_policy_rejected",false,&io::Error::new(io::ErrorKind::InvalidInput,
            format!("{error}; requested {:?} seconds, configured maximum {:?} seconds",call.timeout_seconds,config.max_timeout_seconds)),None)
    }
    else if let Some(endpoint)=config.targets.get(&call.target){
        let cancel=shutdown.child_token();let stop=cancel.clone();
        let invocation=process::invoke(call,endpoint,cancel);tokio::pin!(invocation);
        tokio::select!{biased;
            reply=&mut invocation=>reply,
            // EOF or extra bytes is abandonment. Await settlement; never drop a child owner.
            _=stream.fill_buf()=>{stop.cancel();invocation.await},
        }
    }else{failure(&call,"unknown_target",false,&io::Error::new(io::ErrorKind::NotFound,format!("unregistered target: {}",call.target)),None)};
    publisher.emit_surface(protocol::output::Kind::Data,"invocation.settled",&serde_json::json!({"id":reply.id,"process":reply.process,"failure":reply.failure}));
    let mut raw=serde_json::to_vec(&reply).expect("reply");raw.push(b'\n');
    let delivery=if raw.len()<=REPLY_BYTES {
        match tokio::time::timeout(Duration::from_secs(IO_SECONDS),stream.get_mut().write_all(&raw)).await {Ok(result)=>result,Err(e)=>Err(io::Error::new(io::ErrorKind::TimedOut,e))}
    }else{Err(io::Error::new(io::ErrorKind::FileTooLarge,"gate reply exceeds declared bound"))};
    if let Err(e)=delivery {if report(&context,"reply_delivery_failed",&e,None).is_err(){REPORT_DELIVERY_FAILED.store(true,std::sync::atomic::Ordering::Relaxed);}}

}
async fn serve(config:Config,emergency:&mut mrc_emergency::Boundary)->io::Result<()>{
    use protocol::validation::Validate;config.validate().map_err(io::Error::other)?;
    let path=&config.socket_path;let parent=path.parent().ok_or_else(||io::Error::other("socket parent required"))?;
    let meta=std::fs::symlink_metadata(parent)?;
    if !meta.is_dir() || meta.uid()!=unsafe{libc::geteuid()} || meta.mode()&0o077!=0{return Err(io::Error::other("socket directory must be private and owned by this user"));}
    let lock=std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(path.with_extension("lock"))?;
    if unsafe{libc::flock(lock.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)}!=0{return Err(io::Error::last_os_error());}
    let mut listener=socket::Socket::bind(path)?;
    let mut control_listener=if let Some(path)=&config.control_socket_path {
        Some(control::bind(path)?)
    }else{None};
    let dynamic_exports=Arc::new(tokio::sync::Mutex::new(control::Exports::default()));
    let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut exports=Vec::new();
    let mut startup=None;
    for e in &config.exports{match ssh::Forward::start(e,path,mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(None,None,Some("export_startup".into()))).await{Ok(f)=>exports.push(f),Err(e)=>{startup=Some(e);break;}}}
    let shutdown=CancellationToken::new();let connections=Arc::new(Semaphore::new(config.max_connections));
    let config=Arc::new(config);let mut tasks=JoinSet::new();
    let mut transport_tick=tokio::time::interval(Duration::from_millis(100));
    if let Some(error)=&startup {emergency.failure("startup_failed",mrc_reporting::io_facts(error));}else{emergency.finish();}
    let mut failure=startup;
    if failure.is_none(){loop{tokio::select!{
        _=interrupt.recv()=>break,_=term.recv()=>break,
        _=transport_tick.tick()=>{if exports.iter_mut().any(|e|!e.alive()){failure=Some(io::Error::other("SSH export exited; no reconnect or replay"));break;}},
        Some(result)=tasks.join_next(),if !tasks.is_empty()=>{if let Err(error)=result{failure=Some(io::Error::other(error));break;}},
        accepted=async{match &control_listener {Some(socket)=>socket.listener.accept().await,None=>std::future::pending().await}}=>{
            let (stream,_)=match accepted{Ok(s)=>s,Err(e)=>{failure=Some(e);break;}};
            let Ok(permit)=connections.clone().try_acquire_owned()else{drop(stream);continue;};
            let config=config.clone();let exports=dynamic_exports.clone();
            tasks.spawn(async move{let _permit=permit;control::client(stream,config,exports).await;});
        },
        accepted=listener.listener.accept()=>{let (stream,_)=match accepted{Ok(s)=>s,Err(e)=>{failure=Some(e);break;}};
            let Ok(permit)=connections.clone().try_acquire_owned()else{drop(stream);continue;};
            let config=config.clone();let stop=shutdown.clone();tasks.spawn(async move{let _permit=permit;client(stream,config,stop).await;});}
    }}}
    let cleanup_context=mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(None,None,Some("shutdown".into()));
    shutdown.cancel();while let Some(result)=tasks.join_next().await{if let Err(error)=result{cleanup_failure(&cleanup_context,&mut failure,"invocation_cleanup_failed",io::Error::other(error));}}
    // Exports::stop reports each native failure before returning the first one.
    if let Err(e)=dynamic_exports.lock().await.stop(&cleanup_context).await{if failure.is_none(){failure=Some(e);}}
    if let Some(socket)=&mut control_listener {if let Err(e)=socket.remove(){cleanup_failure(&cleanup_context,&mut failure,"control_socket_cleanup_failed",e);}}
    drop(control_listener);
    for forward in &mut exports{if let Err(e)=forward.stop().await{cleanup_failure(&cleanup_context,&mut failure,"export_cleanup_failed",e);}}
    if let Err(e)=listener.remove(){cleanup_failure(&cleanup_context,&mut failure,"socket_cleanup_failed",e);}drop(listener);drop(lock);
    match failure{Some(e)=>Err(e),None=>Ok(())}
}
macro_rules! static_output {
 ($($arg:tt)*)=>{{use std::io::Write;if let Err(error)=writeln!(std::io::stdout().lock(),$($arg)*){
 let context=mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(None,None,None);
 let _=context.error("output_delivery_failed","Required output could not be delivered",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::DeliveryFailed),false);std::process::exit(3);
 }}};
}
fn main(){
 let mut emergency=mrc_emergency::Boundary::from_environment(mrc_emergency::Entry::MrcRuntimeGate,env!("CARGO_PKG_VERSION"));
 if let Err(code)=mrc_invocation::observation::initialize("mrc-runtime-gate",env!("CARGO_PKG_VERSION")){
  let error=mrc_invocation::observation::RetentionSelection::from_env().err().expect("failed observer initialization");
  emergency.failure("observer_configuration_failed",mrc_reporting::io_facts(&error));std::process::exit(code);
 }
 let runtime=match tokio::runtime::Builder::new_multi_thread().enable_all().build(){
  Ok(runtime)=>runtime,Err(error)=>{
   emergency.failure("runtime_start_failed",mrc_reporting::io_facts(&error));
   let context=mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(None,None,None);
   let _=context.error("runtime_start_failed","Required asynchronous runtime could not start",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::Failed),false);
   std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});
  }
 };
 runtime.block_on(main_async(&mut emergency));
 runtime.shutdown_timeout(std::time::Duration::from_millis(100));
}
async fn main_async(emergency:&mut mrc_emergency::Boundary){

    mrc_reporting::instance_id();
    let args=std::env::args().skip(1).collect::<Vec<_>>();
    if args==["describe","--json"]{static_output!("{}",serde_json::json!({"service":"mrc-runtime-gate","protocol":"mrc-runtime-gate","version":VERSION,"configuration":schema::<Config>(),"request":schema::<Request>(),"response":schema::<Reply>(),"control_request":schema::<ControlRequest>(),"control_response":schema::<ControlReply>(),"max_request_bytes":REQUEST_BYTES,"max_reply_bytes":REPLY_BYTES}));return;}
    if args==["--version"]{static_output!("mrc-runtime-gate {}",env!("CARGO_PKG_VERSION"));return;}
    if args==["--help"]{static_output!("mrc-runtime-gate serve --config ABSOLUTE_JSON_FILE");return;}
    let result=async{if args.len()!=3||args[0]!="serve"||args[1]!="--config"||!Path::new(&args[2]).is_absolute(){return Err(io::Error::new(io::ErrorKind::InvalidInput,"expected serve --config ABSOLUTE_JSON_FILE"));}
        let file=std::fs::File::open(&args[2])?;let mut bytes=Vec::new();std::io::Read::take(file,1_048_577).read_to_end(&mut bytes)?;
        let config=protocol::codec::decode(&bytes,1_048_576).map_err(io::Error::other)?;serve(config,emergency).await}.await;
    if let Err(e)=result{
        emergency.failure("startup_failed",mrc_reporting::io_facts(&e));
        let context=mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(None,None,None);
        let rejected=e.kind()==io::ErrorKind::InvalidInput;
        let outcome=if rejected{protocol::message::ErrorOutcome::Rejected}else{protocol::message::ErrorOutcome::Failed};
        let delivered=context.error("service_failed","Runtime Gate could not complete its service contract",mrc_reporting::io_facts(&e),Some(outcome),false).is_ok();
        std::process::exit(if !delivered||(REPORT_DELIVERY_FAILED.load(std::sync::atomic::Ordering::Relaxed)||mrc_reporting::delivery_failed()){3}else if rejected{2}else{1});
    }
    if REPORT_DELIVERY_FAILED.load(std::sync::atomic::Ordering::Relaxed)||mrc_reporting::delivery_failed(){std::process::exit(3);}
}
use std::io::Read;

/// Only Ping is shared with the invocation listener; mutable control stays separate.
fn ping_reply(bytes:&[u8])->Option<ControlReply> {
    let request:ControlRequest=protocol::codec::decode(bytes,CONTROL_BYTES).ok()?;
    if !matches!(request.command,ControlCommand::Ping{}) {return None;}
    Some(ControlReply{report_id:None,protocol:ControlProtocol::Gate,version:2,id:request.id,result:ControlResult::Pong{}})
}

#[cfg(test)]
mod ping_tests {
    use super::*;
    #[tokio::test]
    async fn incompatible_policy_rejects_before_spawn_with_known_effects() {
        use serde_json::json;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let config:Config=protocol::codec::decode(&serde_json::to_vec(&json!({
            "socket_path":"/tmp/unused-gate", "targets":{"opaque":{"command":"/no-such-policy-test-command","args":[],"cwd":null}},
            "max_connections":1,"max_timeout_seconds":1
        })).unwrap(),REQUEST_BYTES).unwrap();
        let config=Arc::new(config);
        for seconds in [None,Some(2)] {
            let (server,mut peer)=tokio::net::UnixStream::pair().unwrap();
            let request=json!({"protocol":"mrc-runtime-gate","version":VERSION,"id":"policy-test","target":"opaque",
                "timeout_seconds":seconds,"request":{"protocol":"mrc-component","version":1,
                    "trace_id":"12345678-1234-4234-8234-123456789abc","operation":"opaque","input":{},"config":{}}});
            let config=config.clone();
            let task=tokio::spawn(async move {client(server,config,CancellationToken::new()).await});
            let mut bytes=serde_json::to_vec(&request).unwrap();bytes.push(b'\n');
            peer.write_all(&bytes).await.unwrap();
            let mut bytes=vec![];peer.read_to_end(&mut bytes).await.unwrap();task.await.unwrap();
            let reply:Reply=protocol::codec::decode(&bytes,REPLY_BYTES).unwrap();
            let failure=reply.failure.unwrap();
            assert_eq!(failure.code,"timeout_policy_rejected");
            assert!(!failure.effects_uncertain);
            assert_eq!(reply.process.started,Some(false));
        }
    }
    #[test]
    fn invocation_listener_accepts_only_read_only_ping() {
        let mut request=ControlRequest{protocol:ControlProtocol::Gate,version:2,id:mrc_reporting::fresh_id(),command:ControlCommand::Ping{}};
        let reply=ping_reply(&protocol::codec::encode(&request,CONTROL_BYTES).unwrap()).unwrap();
        assert_eq!(reply.id,request.id);
        assert!(matches!(reply.result,ControlResult::Pong{}));
        request.command=ControlCommand::Release{export_id:"test".into()};
        assert!(ping_reply(&protocol::codec::encode(&request,CONTROL_BYTES).unwrap()).is_none());
        request.command=ControlCommand::Ping{};
        request.version=3;
        assert!(ping_reply(&serde_json::to_vec(&request).unwrap()).is_none());
        assert!(ping_reply(b"{}").is_none());
    }
}
