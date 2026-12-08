//! Generic local child exchange. No domain parsing, retries or state transitions.
use protocol::interfaces::runtime_gate::*;
use protocol::validation::Validate;
use std::{io,process::Stdio,time::Duration,os::unix::process::ExitStatusExt};
use tokio::{io::{AsyncRead,AsyncReadExt,AsyncWriteExt},process::Command};
use tokio_util::sync::CancellationToken;
use base64::{Engine,engine::general_purpose::STANDARD};
use serde_json::json;
// Final stream settlement after direct-child exit, not an active-work budget.
const POST_EXIT_DRAIN:Duration=Duration::from_secs(2);
#[cfg(test)]
#[path="../../../tests/verification/test-support/error_isolation.rs"]
mod error_isolation;
struct Capture<R>{reader:R,bytes:Vec<u8>,eof:bool,limit:usize,limited:bool}
impl<R:AsyncRead+Unpin> Capture<R>{
    async fn drain(&mut self)->io::Result<()>{
        let mut b=[0;8192];
        while !self.eof {
            let n=self.reader.read(&mut b).await?;
            if n==0{self.eof=true;break;}
            let keep=n.min(self.limit.saturating_sub(self.bytes.len()));
            self.bytes.extend_from_slice(&b[..keep]);
            if keep<n&&!self.limited{self.limited=true;return Err(io::Error::new(io::ErrorKind::FileTooLarge,"stdout exceeds declared product bound"));}
        } Ok(())
    }
}
fn exited(pid:u32)->io::Result<bool>{
    let mut info:libc::siginfo_t=unsafe{std::mem::zeroed()};
    if unsafe{libc::waitid(libc::P_PID,pid,&mut info,libc::WEXITED|libc::WNOHANG|libc::WNOWAIT)}<0{return Err(io::Error::last_os_error());}
    Ok(unsafe{info.si_pid()}!=0)
}
fn kill(pid:u32)->io::Result<()>{
    if unsafe{libc::kill(-(pid as i32),libc::SIGKILL)}==0{return Ok(());}
    let error=io::Error::last_os_error();
    if error.raw_os_error()==Some(libc::ESRCH){Ok(())}else{Err(error)}
}
async fn execution_budget(seconds:Option<u64>) {
    match seconds {
        Some(seconds)=>tokio::time::sleep(Duration::from_secs(seconds)).await,
        None=>std::future::pending::<()>().await,
    }
}
#[cfg(test)]
mod budget_tests {
    use super::*;
    use std::{future::Future, task::Poll};
    #[tokio::test(start_paused=true)]
    async fn natural_execution_has_no_timer_and_explicit_budget_is_not_shortened() {
        let unlimited=execution_budget(None);tokio::pin!(unlimited);
        let selected=execution_budget(Some(7200));tokio::pin!(selected);
        assert!(matches!(std::future::poll_fn(|cx|Poll::Ready(unlimited.as_mut().poll(cx))).await,Poll::Pending));
        assert!(matches!(std::future::poll_fn(|cx|Poll::Ready(selected.as_mut().poll(cx))).await,Poll::Pending));
        tokio::time::advance(Duration::from_secs(3601)).await;
        assert!(matches!(std::future::poll_fn(|cx|Poll::Ready(selected.as_mut().poll(cx))).await,Poll::Pending));
        tokio::time::advance(Duration::from_secs(3599)).await;
        selected.await;
        tokio::time::advance(Duration::from_secs(86400)).await;
        assert!(matches!(std::future::poll_fn(|cx|Poll::Ready(unlimited.as_mut().poll(cx))).await,Poll::Pending));
    }
}
pub async fn invoke(mut call:Request,endpoint:&Endpoint,cancel:CancellationToken)->Reply{
    if let Some(config)=&endpoint.config {
        if !config.is_object() || call.request.config.as_object().is_none_or(|c| !c.is_empty()) {
            return Reply::failed(call.id.clone(),"bound_config_override",false);
        }
        call.request.config=config.clone();
        if call.validate().is_err() {
            return Reply::failed(call.id.clone(),"bound_request_too_large",false);
        }
    }
    let mut reply=Reply::failed(call.id.clone(),"cancelled",false);
    if cancel.is_cancelled(){return reply;}
    let expected=protocol::error_store::Expected{component:None,trace_id:Some(call.request.trace_id),request_id:call.request.request_id.clone(),operation:Some(call.request.operation.clone()),executable:Some(endpoint.command.to_string_lossy().into())};
    let mut observation=match mrc_invocation::observation::for_request("mrc-runtime-gate",env!("CARGO_PKG_VERSION"),expected,endpoint.ssh.is_some()) {
        Ok(o)=>o,Err(error)=>return crate::failure(&call,"retention_configuration_invalid",false,&error,None),
    };
    let reference=observation.reference();
    let mut command=match mrc_invocation::command(&endpoint.command,&endpoint.args,endpoint.ssh.as_ref(),endpoint.cwd.as_deref()){
        Ok(c)=>Command::from(c),Err(error)=>{
            observation.mark_abnormal();let mut reply=crate::failure(&call,"input_invalid",false,&io::Error::new(io::ErrorKind::InvalidInput,error),Some(reference.clone()));
            match observation.finish_async(true,json!({"started":false})).await {
                Ok(summary)=>reply.observed_reports=Some(summary),
                Err(error)=>reply.failure=crate::failure_after(&call,reply.failure.as_ref(),"observer_finish_failed",false,&error,Some(reference)).failure,
            }return reply;
        },
    };
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).kill_on_drop(true);
    let mut child=match command.spawn(){Ok(c)=>c,Err(error)=>{
        observation.mark_abnormal();let mut reply=crate::failure(&call,"spawn_failed",false,&error,Some(reference.clone()));
        match observation.finish_async(false,json!({"started":false})).await {
            Ok(summary)=>reply.observed_reports=Some(summary),
            Err(error)=>reply.failure=crate::failure_after(&call,reply.failure.as_ref(),"observer_finish_failed",false,&error,Some(reference)).failure,
        }return reply;
    }};
    let pid=child.id().expect("spawned child");reply.process.started=Some(true);reply.failure=None;
    let mut stdin=child.stdin.take().unwrap();
    let mut out=Capture{reader:child.stdout.take().unwrap(),bytes:vec![],eof:false,limit:STDOUT_BYTES,limited:false};
    let mut stderr=child.stderr.take().unwrap();let mut stderr_eof=false;
    let mut input=serde_json::to_vec(&call.request).expect("admitted request");input.push(b'\n');
    let deadline=execution_budget(call.timeout_seconds);tokio::pin!(deadline);
    let mut identity_owned=true;
    let mut failure={
        let pipes=async{
            tokio::try_join!(async move{let r=stdin.write_all(&input).await;drop(stdin);r.map_err(|e|("request_write_failed",e))},async {out.drain().await.map_err(|e|("stdout_read_failed",e))},async {observation.drain(&mut stderr,&mut stderr_eof).await.map_err(|e|("stderr_read_failed",e))}).map(|_|())
        };
        let exit=async{
            loop {
                if exited(pid)? {return Ok::<(),io::Error>(());}
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::pin!(pipes,exit);
        let drain=tokio::time::sleep(POST_EXIT_DRAIN);tokio::pin!(drain);
        let mut pipes_done=false;let mut exit_seen=false;
        loop {
            if pipes_done&&exit_seen {break None;}
            tokio::select!{biased;
                result=&mut pipes,if !pipes_done=>{pipes_done=true;if let Err(error)=result{break Some(error);}},
                result=&mut exit,if !exit_seen=>match result {
                    Ok(())=>{exit_seen=true;drain.as_mut().reset(tokio::time::Instant::now()+POST_EXIT_DRAIN);},
                    Err(error)=>{identity_owned=false;break Some(("wait_failed",error));},
                },
                _=cancel.cancelled()=>break Some(("cancelled",io::Error::new(io::ErrorKind::Interrupted,"caller cancelled invocation"))),
                _=&mut deadline=>break Some(("timeout",io::Error::new(io::ErrorKind::TimedOut,"invocation deadline reached"))),
                _=&mut drain,if exit_seen=>break Some(("post_exit_drain_uncertain",io::Error::new(io::ErrorKind::TimedOut,"direct child exited but invocation streams did not settle"))),
            }
        }
    };
    if let Some((code,error))=failure.take(){
        observation.mark_abnormal();
        reply.failure=crate::failure_after(&call,reply.failure.as_ref(),code,true,&error,Some(reference.clone())).failure;
    }
    // Pin the process group with the unreaped leader before signalling it.
    if identity_owned && let Err(error)=kill(pid){observation.mark_abnormal();reply.failure=crate::failure_after(&call,reply.failure.as_ref(),"signal_failed",true,&error,Some(reference.clone())).failure;}
    // Preserve a known direct-child status even when an escaped descendant keeps
    // a stream open beyond cleanup. Reaping ends ownership of the numeric PID.
    let mut status=None;
    let cleanup=tokio::time::timeout(Duration::from_secs(CLEANUP_SECONDS),async{
        tokio::join!(async{status=Some(child.wait().await);},out.drain(),observation.drain(&mut stderr,&mut stderr_eof))
    }).await;
    match cleanup {
        Ok(((),stdout,stderr))=>{
            for (phase,result) in [("stdout_read_failed",stdout),("stderr_read_failed",stderr)]{if let Err(error)=result{observation.mark_abnormal();reply.failure=crate::failure_after(&call,reply.failure.as_ref(),phase,true,&error,Some(reference.clone())).failure;}}
        },
        Err(error)=>{observation.mark_abnormal();reply.failure=crate::failure_after(&call,reply.failure.as_ref(),"settlement_uncertain",true,&io::Error::new(io::ErrorKind::TimedOut,error),Some(reference.clone())).failure;},
    }
    if let Some(status)=status {
        match status{Ok(status)=>{reply.process.settled=true;reply.process.exit_code=status.code();reply.process.signal=status.signal();},Err(error)=>{observation.mark_abnormal();reply.failure=crate::failure_after(&call,reply.failure.as_ref(),"wait_failed",true,&error,Some(reference.clone())).failure;}}
    }
    if mrc_invocation::transport_lost(endpoint.ssh.as_ref(),reply.process.exit_code) || !out.eof || !stderr_eof {
        observation.mark_abnormal();reply.failure=crate::failure_after(&call,reply.failure.as_ref(),"settlement_uncertain",true,&io::Error::other("process or stream settlement unconfirmed"),Some(reference.clone())).failure;
    }
    reply.process.stdout_eof=out.eof;reply.process.stderr_eof=stderr_eof;
    reply.stdout_base64=STANDARD.encode(&out.bytes);
    if reply.process.exit_code!=Some(0) {observation.mark_abnormal();}
    match observation.finish_async(stderr_eof,serde_json::to_value(&reply.process).expect("process facts")).await {
        Ok(summary)=>{
            if reply.process.exit_code!=Some(0) && summary.terminal_summary.is_none() && reply.failure.is_none(){
                // The owner knows termination, never the unreported internal cause.
                let _=crate::failure(&call,"child_terminated_without_report",true,&io::Error::other("dependency terminated without a terminal report"),Some(reference));
            }
            reply.observed_reports=Some(summary);
        },
        Err(error)=>reply.failure=crate::failure_after(&call,reply.failure.as_ref(),"observer_finish_failed",true,&error,Some(reference)).failure,
    }
    reply
}
#[cfg(test)]
mod tests {
 use super::*;
 use serde_json::json;
 fn call()->Request{protocol::codec::decode(&serde_json::to_vec(&json!({"protocol":"mrc-runtime-gate","version":VERSION,"id":"call","target":"opaque","timeout_seconds":1,
 "request":{"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"opaque","input":{},"config":{}}})).unwrap(),REQUEST_BYTES).unwrap()}
 fn python(script:&str)->Endpoint{Endpoint{config:None,ssh:None, command:"/usr/bin/python3".into(),args:vec!["-c".into(),script.into()],cwd:None}}
 #[tokio::test]
 async fn channels_are_opaque_and_nonzero_is_a_process_fact(){
  if error_isolation::without_inherited_retention("process::tests::channels_are_opaque_and_nonzero_is_a_process_fact") {return;}
  let r=invoke(call(),&python("import sys;sys.stdin.readline();sys.stdout.buffer.write(bytes([0,255,10]));sys.stderr.buffer.write(b'opaque');sys.exit(7)"),CancellationToken::new()).await;
  assert!(r.failure.is_none());assert_eq!(r.process.exit_code,Some(7));assert!(r.process.stdout_eof&&r.process.stderr_eof);
  assert_eq!(STANDARD.decode(r.stdout_base64).unwrap(),[0,255,10]);assert_eq!(r.observed_reports.unwrap().reporting_state,protocol::observation::ReportingState::Incomplete);
 }
 #[tokio::test]
 async fn missing_target_executable_never_starts_and_precancel_never_dispatches(){
  if error_isolation::without_inherited_retention("process::tests::missing_target_executable_never_starts_and_precancel_never_dispatches") {return;}
  let endpoint=Endpoint{config:None,ssh:None, command:"/mrc-test-missing".into(),args:vec![],cwd:None};
  let r=invoke(call(),&endpoint,CancellationToken::new()).await;assert_eq!(r.process.started,Some(false));assert!(!r.failure.as_ref().unwrap().effects_uncertain);
  let c=CancellationToken::new();c.cancel();let r=invoke(call(),&endpoint,c).await;assert_eq!(r.failure.unwrap().code,"cancelled");
 }
 #[tokio::test]
 async fn timeout_keeps_received_bytes_and_reaps_owned_process(){
  if error_isolation::without_inherited_retention("process::tests::timeout_keeps_received_bytes_and_reaps_owned_process") {return;}
  let r=invoke(call(),&python("import sys,time;sys.stdin.readline();print('receipt',flush=True);time.sleep(30)"),CancellationToken::new()).await;
  assert_eq!(r.failure.as_ref().unwrap().code,"timeout");assert!(r.failure.unwrap().effects_uncertain);assert!(r.process.settled&&r.process.stdout_eof&&r.process.stderr_eof);
  assert_eq!(STANDARD.decode(r.stdout_base64).unwrap(),b"receipt\n");
 }
 #[tokio::test]
 async fn cancellation_closes_and_settles_child_without_replay(){
  if error_isolation::without_inherited_retention("process::tests::cancellation_closes_and_settles_child_without_replay") {return;}
  let c=CancellationToken::new();let trigger=c.clone();
  let task=tokio::spawn(async move{tokio::time::sleep(Duration::from_millis(50)).await;trigger.cancel();});
  let mut request=call();request.timeout_seconds=None;
  let r=invoke(request,&python("import sys,time;sys.stdin.readline();time.sleep(30)"),c).await;task.await.unwrap();
  assert_eq!(r.failure.unwrap().code,"cancelled");assert!(r.process.settled);
 }
 #[tokio::test]
 async fn output_limit_is_a_failure_and_never_silently_truncated_success(){
  if error_isolation::without_inherited_retention("process::tests::output_limit_is_a_failure_and_never_silently_truncated_success") {return;}
  let r=invoke(call(),&python("import sys;sys.stdin.readline();sys.stdout.buffer.write(b'x'*(17*1024*1024))"),CancellationToken::new()).await;
  assert!(r.failure.is_some());assert!(r.process.settled);assert_eq!(STANDARD.decode(r.stdout_base64).unwrap().len(),STDOUT_BYTES);
 }
 #[tokio::test]
 async fn post_exit_held_pipes_are_bounded_and_keep_known_leader_status(){
  if error_isolation::without_inherited_retention("process::tests::post_exit_held_pipes_are_bounded_and_keep_known_leader_status") {return;}
  for escaped in [false,true] {
   let mut request=call();request.timeout_seconds=None;
   let script=format!("import sys,subprocess;sys.stdin.readline();print('receipt',flush=True);subprocess.Popen([sys.executable,'-c','import signal,time;signal.signal(signal.SIGTERM,signal.SIG_IGN);time.sleep(6)'],start_new_session={})",if escaped{"True"}else{"False"});
   let r=tokio::time::timeout(Duration::from_secs(8),invoke(request,&python(&script),CancellationToken::new())).await.expect("post-exit settlement must be bounded");
   assert_eq!(r.failure.as_ref().unwrap().code,"post_exit_drain_uncertain");
   assert!(r.failure.unwrap().effects_uncertain);
   assert!(r.process.settled);assert_eq!(r.process.exit_code,Some(0));
   assert_eq!(STANDARD.decode(r.stdout_base64).unwrap(),b"receipt\n");
   assert_eq!(r.process.stdout_eof,!escaped);assert_eq!(r.process.stderr_eof,!escaped);
  }
 }
 #[tokio::test]
 async fn post_exit_short_tail_is_drained_without_failure(){
  if error_isolation::without_inherited_retention("process::tests::post_exit_short_tail_is_drained_without_failure") {return;}
  let mut request=call();request.timeout_seconds=None;
  let r=invoke(request,&python("import sys,subprocess;sys.stdin.readline();print('head',flush=True);subprocess.Popen([sys.executable,'-c',\"import time;time.sleep(.05);print('tail')\"])") ,CancellationToken::new()).await;
  assert!(r.failure.is_none());assert_eq!(r.process.exit_code,Some(0));
  assert!(r.process.stdout_eof&&r.process.stderr_eof);
  assert_eq!(STANDARD.decode(r.stdout_base64).unwrap(),b"head\ntail\n");
 }
 #[tokio::test]
 async fn confirmed_completion_survives_later_cancellation(){
  if error_isolation::without_inherited_retention("process::tests::confirmed_completion_survives_later_cancellation") {return;}
  let c=CancellationToken::new();let r=invoke(call(),&python("import sys;sys.stdin.readline();print('complete')"),c.clone()).await;
  c.cancel();assert!(r.failure.is_none());assert_eq!(r.process.exit_code,Some(0));
 }
}

#[cfg(test)]
mod streaming_tests {
 use super::*;
 #[tokio::test]
 async fn bound_config_is_server_selected_and_never_merges_caller_input(){
  if error_isolation::without_inherited_retention("process::streaming_tests::bound_config_is_server_selected_and_never_merges_caller_input") {return;}
  let raw=json!({"protocol":"mrc-runtime-gate","version":VERSION,"id":"bound-client","target":"component","request":{"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"original-id","operation":"future_operation","input":{"untouched":true},"config":{}}});
  let endpoint=Endpoint{config:Some(json!({"server_setting":"private-path"})),ssh:None,command:"/usr/bin/python3".into(),args:vec!["-c".into(),"import json,sys; print(json.dumps(json.load(sys.stdin)))".into()],cwd:None};
  let request:Request=serde_json::from_value(raw.clone()).unwrap();
  let reply=invoke(request,&endpoint,CancellationToken::new()).await;
  assert!(reply.failure.is_none());
  let child:serde_json::Value=serde_json::from_slice(&STANDARD.decode(reply.stdout_base64).unwrap()).unwrap();
  let mut expected=raw["request"].clone();expected["config"]=endpoint.config.clone().unwrap();
  // Deserialization supplies only the common envelope defaults.
  let expected:protocol::tools::Request=serde_json::from_value(expected).unwrap();
  assert_eq!(child,serde_json::to_value(expected).unwrap());
  let mut override_request=raw;override_request["request"]["config"]=json!({"server_setting":"override"});
  let rejected=invoke(serde_json::from_value(override_request).unwrap(),&endpoint,CancellationToken::new()).await;
  assert_eq!(rejected.process.started,Some(false));let failure=rejected.failure.unwrap();assert_eq!(failure.code,"bound_config_override");assert!(!failure.effects_uncertain);
 }
 #[tokio::test]
 async fn more_than_old_stderr_limit_and_many_nonterminal_errors_allow_success(){
  if error_isolation::without_inherited_retention("process::streaming_tests::more_than_old_stderr_limit_and_many_nonterminal_errors_allow_success") {return;}
  let request:Request=protocol::codec::decode(&serde_json::to_vec(&json!({"protocol":"mrc-runtime-gate","version":VERSION,"id":"fixture","target":"opaque","timeout_seconds":10,"request":{"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"external-fixture","operation":"opaque","input":{},"config":{}}})).unwrap(),REQUEST_BYTES).unwrap();
  let script=r#"import sys,json,uuid
r=json.loads(sys.stdin.readline())
instance=str(uuid.uuid4())
for n in range(900):
 print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(uuid.uuid4()),instance_id=instance,component='fixture',component_version='1',timestamp_ms=1,trace_id=r['trace_id'],request_id=r['request_id'],level='error',disposition='observation',code='attempt_failed',message='Attempt failed',facts_version=1,facts={'native_message':'x'*200})),file=sys.stderr)
print('product')
"#;
  let endpoint=Endpoint{config:None,ssh:None,command:"/usr/bin/python3".into(),args:vec!["-c".into(),script.into()],cwd:None};
  let reply=invoke(request,&endpoint,CancellationToken::new()).await;
  assert!(reply.failure.is_none(),"{:?}",serde_json::to_value(&reply).unwrap());assert_eq!(reply.process.exit_code,Some(0));
  let summary=reply.observed_reports.unwrap();assert_eq!(summary.report_refs.len(),16);assert!(summary.observed_bytes>500_000);assert!(summary.terminal_summary.is_none());assert_eq!(summary.reporting_state,protocol::observation::ReportingState::Valid);
  assert_eq!(STANDARD.decode(reply.stdout_base64).unwrap(),b"product\n");
 }
}
