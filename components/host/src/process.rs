//! Host owns process settlement and observes stderr without interpreting products.
use mrc_wire_host::host::{Invocation,ExitStatus};
use protocol::message::ErrorCode;
use std::{io,os::unix::process::ExitStatusExt,process::Stdio,time::Duration};
use tokio::{io::{AsyncReadExt,AsyncWriteExt},process::Command,time::{Instant,interval}};
use tokio_util::sync::CancellationToken;
use nix::{sys::signal::{kill,killpg,Signal},unistd::Pid};
use serde_json::json;
fn failure(code:&str,uncertain:bool)->ExitStatus {ExitStatus{exit_code:None,signal:None,cancellation_requested:false,uncertain,code:Some(code.parse::<ErrorCode>().expect("Wire code"))}}
struct OwnedChild {pid:Pid,armed:bool,context:mrc_reporting::Context,reference:protocol::report::ObservationRef}
impl Drop for OwnedChild{
 fn drop(&mut self){if self.armed{
  let result=killpg(self.pid,Signal::SIGKILL);let mut facts=json!({"phase":"abandoned_activity","pid":self.pid.as_raw(),"settlement_confirmed":false}).as_object().unwrap().clone();
  if let Err(error)=result{facts.extend(mrc_reporting::io_facts(&io::Error::from_raw_os_error(error as i32)));}
  if let Ok(mut header)=self.context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"activity_abandoned","Activity owner was dropped before settlement",facts){header.dependencies=Some(vec![self.reference.clone()]);let _=self.context.emit(header);}
 }}
}
pub async fn invoke(invocation:Invocation,cancel:CancellationToken)->ExitStatus {
 let mut stopped=false;
 invoke_tracked(invocation,cancel,&mut stopped).await
}
pub(crate) async fn invoke_tracked(mut invocation:Invocation,cancel:CancellationToken,stopped:&mut bool)->ExitStatus {
 *stopped=false;
 if invocation.validate().is_err(){return failure("input_invalid",false);}
 let prepared=invocation.retention==protocol::interfaces::invocation::Retention::Prepared;
 let reporting_component=invocation.reporting_component.clone();
 let trace_id=invocation.payload.get("trace_id").and_then(|v|serde_json::from_value(v.clone()).ok());
 let expected=protocol::error_store::Expected{component:reporting_component.clone(),trace_id:invocation.payload.get("trace_id").and_then(|v|serde_json::from_value(v.clone()).ok()),request_id:invocation.payload.get("request_id").and_then(|v|v.as_str()).map(str::to_owned),operation:invocation.payload.get("operation").and_then(|v|v.as_str()).map(str::to_owned),executable:Some(invocation.endpoint.command.to_string_lossy().into())};
 let mut observation=match if prepared {
  Ok(mrc_invocation::observation::for_request_selected("mrcd",env!("CARGO_PKG_VERSION"),expected,invocation.endpoint.ssh.is_some(),mrc_invocation::observation::RetentionSelection::disabled()).await_selection())
 }else{mrc_invocation::observation::for_request("mrcd",env!("CARGO_PKG_VERSION"),expected,invocation.endpoint.ssh.is_some())} {
  Ok(o)=>o,Err(e)=>{
   let c=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(None,None,None);
   let _=c.error("retention_configuration_invalid","Selected retention configuration is invalid",mrc_reporting::io_facts(&e),None,false);
   return failure("input_invalid",false);
  },
 };
 if let Some(component)=&reporting_component{observation.scope_terminals(component.clone(),None);}
 // Host is the entry owner, including when Submit transfers execution ownership.
 let trace=invocation.payload.get("trace_id").and_then(|v|v.as_str()).map(str::to_owned);
 observation.on_retention_failure(move |facts,reader|{
  let mut journal=mrc_emergency::Journal::from_environment(mrc_emergency::Entry::Mrcd,env!("CARGO_PKG_VERSION"));
  journal.retention_failure(trace.as_deref(),facts,reader)
 });
 let mut input=zeroize::Zeroizing::new(serde_json::to_vec(&invocation.payload).expect("JSON value"));input.push(b'\n');
 if prepared{invocation.endpoint.args.push(if invocation.endpoint.ssh.is_some(){"--retention-handoff=remote"}else{"--retention-handoff=local"}.into());}
 let command_result=if prepared{
  mrc_invocation::command_selected(&invocation.endpoint.command,&invocation.endpoint.args,invocation.endpoint.ssh.as_ref(),invocation.cwd.as_deref().map(std::path::Path::new),&mrc_invocation::observation::RetentionSelection::disabled())
 }else{mrc_invocation::command(&invocation.endpoint.command,&invocation.endpoint.args,invocation.endpoint.ssh.as_ref(),invocation.cwd.as_deref().map(std::path::Path::new))};
 let mut command=match command_result {
  Ok(c)=>Command::from(c),Err(e)=>{
   let _=observation.native_failure("input_invalid","Invalid process endpoint",&io::Error::new(io::ErrorKind::InvalidInput,e),Default::default());
   let _=observation.finish_async(false,json!({"started":false})).await;return failure("input_invalid",false);
  },
 };
 command.stdin(Stdio::piped()).stdout(if prepared{Stdio::piped()}else{Stdio::null()}).stderr(Stdio::piped()).process_group(0).kill_on_drop(false);
 let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(invocation.payload["trace_id"].as_str().and_then(|id|id.parse().ok()),None,None);
 let mut possible_ssh=invocation.endpoint.ssh.is_some();drop(invocation);
 #[cfg(target_os="linux")]
 {
  let parent=unsafe{nix::libc::getpid()};
  unsafe {
   command.pre_exec(move || {
    if nix::libc::prctl(nix::libc::PR_SET_PDEATHSIG,nix::libc::SIGKILL,0,0,0)!=0 {
     return Err(io::Error::last_os_error());
    }
    if nix::libc::getppid()!=parent {return Err(io::Error::from_raw_os_error(nix::libc::ECANCELED));}
    Ok(())
   });
  }
 }
 let mut child=match command.spawn(){Ok(child)=>child,Err(e)=>{
  let _=observation.native_failure("endpoint_spawn_failed","Activity process could not start",&e,Default::default());
  let _=observation.finish_async(false,json!({"started":false})).await;return failure("endpoint_spawn_failed",false);
 }};
 let pid=Pid::from_raw(child.id().expect("spawned PID") as i32);let mut owner=OwnedChild{pid,armed:true,context,reference:observation.reference()};
 let mut stdin=child.stdin.take().expect("stdin");let mut stderr=child.stderr.take().expect("stderr");let mut eof=false;let mut read_failed=false;
 let transfer=async {let result=tokio::time::timeout(Duration::from_secs(5),stdin.write_all(&input)).await;drop(input);result.map_err(|e|io::Error::new(io::ErrorKind::TimedOut,e))??;Ok::<_,io::Error>(stdin)};
 tokio::pin!(transfer);
 let handoff=read_handoff(child.stdout.take(),trace_id);
 tokio::pin!(handoff);
 let mut handoff_done=!prepared;let mut handoff_stdin=None;
 let mut delivered=false;let mut code=None;let mut deadline=None;let mut forced=false;let mut requested=false;
 let mut tick=interval(Duration::from_millis(10));let mut buf=[0u8;8192];
 let mut result=loop {
  match child.try_wait(){
   Ok(Some(status))=>{owner.armed=false;break ExitStatus{exit_code:status.code(),signal:status.signal(),cancellation_requested:requested,uncertain:forced||read_failed||status.signal().is_some()||possible_ssh&&status.code()==Some(255),code:code.or_else(||(!delivered).then(||"dependency_error".parse().unwrap()))};},
   Err(e)=>{owner.armed=false;let _=observation.native_failure("endpoint_wait_failed","Activity wait failed",&e,Default::default());break failure("dependency_error",true);},Ok(None)=>{}
  }
  if observation.archive_failed(){code=Some("dependency_error".parse().unwrap());}
  if (cancel.is_cancelled()||code.is_some())&&deadline.is_none(){
   requested=cancel.is_cancelled();
   if let Err(e)=kill(pid,Signal::SIGTERM){let _=observation.native_failure("endpoint_signal_failed","Activity signal failed",&io::Error::from_raw_os_error(e as i32),json!({"signal":"SIGTERM"}).as_object().unwrap().clone());}
   deadline=Some(Instant::now()+Duration::from_secs(5));
  }
  if deadline.is_some_and(|d|Instant::now()>=d){
   if forced {observation.mark_abnormal();break failure("dependency_error",true);}
   if let Err(e)=killpg(pid,Signal::SIGKILL){let _=observation.native_failure("endpoint_signal_failed","Activity group signal failed",&io::Error::from_raw_os_error(e as i32),json!({"signal":"SIGKILL"}).as_object().unwrap().clone());}
   forced=true;deadline=Some(Instant::now()+Duration::from_secs(1));
  }
  tokio::select!{biased;
   n=stderr.read(&mut buf),if !eof&&!read_failed=>match n {
    Ok(0)=>eof=true,Ok(n)=>observation.stderr_bytes(&buf[..n]),Err(e)=>{read_failed=true;let _=observation.native_failure("endpoint_read_failed","Activity stderr read failed",&e,Default::default());code=Some("dependency_error".parse().unwrap());},
   },
   sent=&mut transfer,if !delivered&&code.is_none()=>match sent {
    Ok(stdin)=>{delivered=true;if prepared{handoff_stdin=Some(stdin);}},Err(e)=>{let _=observation.native_failure("endpoint_write_failed","Activity request transfer failed",&e,Default::default());code=Some("dependency_error".parse().unwrap());},
   },
   selected=&mut handoff,if delivered&&!handoff_done=>{
    handoff_done=true;
    let result=match selected{
     Ok((selection,replacement))=>match observation.select_retention(selection){
      Ok(())=>{
       if let Some(replacement)=replacement{
        possible_ssh|=replacement.ssh;
        observation.scope_terminals(reporting_component.clone().expect("prepared reporting owner"),Some(replacement.component));
       }
       let ready=protocol::interfaces::invocation::RetentionReady{protocol:protocol::interfaces::invocation::RetentionProtocol::MrcRetention,version:2,trace_id:trace_id.expect("validated handoff trace")};
       let mut bytes=serde_json::to_vec(&ready).expect("acknowledgement");bytes.push(b'\n');
       tokio::time::timeout(Duration::from_secs(5),handoff_stdin.as_mut().expect("request delivered").write_all(&bytes)).await.map_err(|e|io::Error::new(io::ErrorKind::TimedOut,e)).and_then(|r|r)
      },Err(error)=>Err(error),
     },Err(error)=>Err(error),
    };
    handoff_stdin=None;
    if let Err(error)=result{let _=observation.native_failure("dependency_error","Prepared Error selection handoff failed",&error,Default::default());code=Some("dependency_error".parse().unwrap());}
   },
   _=cancel.cancelled(),if deadline.is_none()=>{},_=tick.tick()=>{}
  }
 };
 if owner.armed{
  // Only a still-unreaped child may be signalled. A failed wait disarms this
  // path; its numeric PID must not be reused as proof of ownership.
  if let Err(error)=killpg(pid,Signal::SIGKILL){if error!=nix::errno::Errno::ESRCH{let _=observation.native_failure("endpoint_signal_failed","Final activity cleanup failed",&io::Error::from_raw_os_error(error as i32),Default::default());}}
  match tokio::time::timeout(Duration::from_secs(3),child.wait()).await{
   Ok(Ok(status))=>{result.exit_code=status.code();result.signal=status.signal();},
   Ok(Err(error))=>{let _=observation.native_failure("endpoint_wait_failed","Final activity wait failed",&error,Default::default());},
   Err(error)=>{let _=observation.native_failure("endpoint_wait_failed","Final activity wait deadline expired",&io::Error::new(io::ErrorKind::TimedOut,error),Default::default());},
  }
 }
 owner.armed=false; // Explicit final cleanup attempted; Child drop retains only the pending reap.
 if !read_failed&&!eof {
  match tokio::time::timeout(Duration::from_secs(3),observation.drain(&mut stderr,&mut eof)).await {
   Ok(Ok(()))=>{},other=>{
    let error=match other{Ok(Err(e))=>e,Err(e)=>io::Error::new(io::ErrorKind::TimedOut,e),_=>unreachable!()};
    let _=observation.native_failure("endpoint_read_failed","Activity stderr drain did not settle",&error,Default::default());result.uncertain=true;
   },
  }
 }
 // Derive execution settlement before archiving its process facts. Successful
 // retention must never overwrite an owner's declaration of unknown effects.
 if reporting_component.is_some(){
  match observation.supervised_terminal(eof,result.exit_code){
   Ok(Some(terminal))=>{
    *stopped = !result.uncertain && result.cancellation_requested && result.exit_code==Some(1)
      && result.code.is_none() && terminal.component=="mrc-run" && terminal.code=="cancelled"
      && observation.terminal_cancel_stopped();
    result.uncertain|=terminal.settlement.is_some();
   },
   Ok(None)=>{},
   Err(_)=>{result.code=Some("dependency_error".parse().unwrap());result.uncertain=true;},
  }
 }
 if result.exit_code!=Some(0)||result.uncertain {observation.mark_abnormal();}
 match observation.finish_async(eof,serde_json::to_value(&result).expect("process facts")).await {
  Ok(summary)=>{
   if matches!(summary.retention_state,protocol::observation::RetentionState::Unconfirmed|protocol::observation::RetentionState::Failed){result.code=Some("dependency_error".parse().unwrap());result.uncertain=true;}
  },
  Err(_)=>{result.code=Some("dependency_error".parse().unwrap());result.uncertain=true;},
 }
 if result.code.is_some(){*stopped=false;}
 result
}

async fn read_handoff(stdout:Option<tokio::process::ChildStdout>,trace:Option<protocol::TraceId>)->io::Result<(mrc_invocation::observation::RetentionSelection,Option<protocol::interfaces::invocation::Replacement>)>{
 use tokio::io::AsyncBufReadExt;
 use protocol::interfaces::invocation as api;
 let stdout=stdout.ok_or_else(||io::Error::other("handoff stream missing"))?;
 let mut bytes=Vec::new();
 // This runs alongside stderr drain, process settlement and cancellation. It
 // does not introduce a preparation watchdog or infer execution progress.
 tokio::io::BufReader::new(stdout).take((api::RETENTION_HANDOFF_LIMIT+1)as u64).read_until(b'\n',&mut bytes).await?;
 if bytes.last()!=Some(&b'\n')||bytes.len()>api::RETENTION_HANDOFF_LIMIT{return Err(io::Error::new(io::ErrorKind::InvalidData,"missing or oversized retention handoff"));}
 let handoff:api::RetentionHandoff=protocol::codec::decode(&bytes[..bytes.len()-1],api::RETENTION_HANDOFF_LIMIT).map_err(io::Error::other)?;
 if Some(handoff.trace_id)!=trace{return Err(io::Error::new(io::ErrorKind::InvalidData,"retention handoff correlation mismatch"));}
 match handoff.socket{
  None=>Ok((mrc_invocation::observation::RetentionSelection::disabled(),handoff.replacement)),
  Some(socket)=>{
   let selection=mrc_invocation::observation::RetentionSelection::socket(socket.clone())?;
   tokio::task::spawn_blocking(move||mrc_invocation::archive::ping(&socket)).await.map_err(io::Error::other)??;Ok((selection,handoff.replacement))
  },
 }
}
