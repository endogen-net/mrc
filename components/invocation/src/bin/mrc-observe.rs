//! Root process boundary. No model, product, or domain interpretation.
use mrc_invocation::observation::{Observation,RetentionSelection};
use mrc_reporting::{Reporter,Context,report::{Level,Disposition,Frame}};
use protocol::error_store::{Descriptor,Emitter,Expected,BoundaryKind};
use std::{io::{self,Read},os::{fd::AsRawFd,unix::process::{CommandExt,ExitStatusExt}},process::{Command,Stdio},sync::atomic::{AtomicI32,Ordering},time::{Instant,Duration}};
use serde_json::{json,Value};
static SIGNAL:AtomicI32=AtomicI32::new(0);
extern "C" fn signal(n:i32){SIGNAL.store(n,Ordering::Relaxed);}
fn descriptor(expected:Expected,root:bool)->Descriptor{Descriptor{observer:Emitter{component:"mrc-observe".into(),instance_id:mrc_reporting::instance_id().into()},boundary_kind:if root{BoundaryKind::RootSupervision}else{BoundaryKind::MrcProcess},expected,source_exclusions:vec!["stdin, stdout, and environment are not captured".into()]}}
fn own(root:&mut Observation,context:&Context,code:&str,message:&str,facts:Value,dependency:Option<protocol::report::ObservationRef>)->io::Result<()>{
 let mut report=context.header(Level::Error,Disposition::Observation,code,message,facts.as_object().ok_or_else(||io::Error::other("facts object required"))?.clone())?;
 report.dependencies=dependency.map(|d|vec![d]);let mut bytes=protocol::codec::encode(&Frame::Report(report.clone()),protocol::report::FRAME_BYTES-1).map_err(io::Error::other)?;bytes.push(b'\n');
 // Root is the sole exception that observes its own supervision reports.
 let _=context.emit(report)?;root.stderr_bytes(&bytes);Ok(())
}
fn run()->io::Result<i32>{
 let args:Vec<_>=std::env::args_os().skip(1).collect();
 let (selection,program)=if args.first().is_some_and(|s|s=="--error-socket"){
  if args.len()<4||args[2]!="--"{return Err(io::Error::new(io::ErrorKind::InvalidInput,"usage: mrc-observe --error-socket PATH -- PROGRAM ARG..."));}
  (RetentionSelection::socket(args[1].clone().into())?,3)
 }else if args.first().is_some_and(|s|s=="--") {(RetentionSelection::from_env()?,1)}else{return Err(io::Error::new(io::ErrorKind::InvalidInput,"expected -- before program"));};
 let executable=args.get(program).ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"program required"))?;
 let reporter=Reporter::new("mrc-observe",env!("CARGO_PKG_VERSION"));let context=reporter.context(None,None,None);
 let mut root=Observation::begin(descriptor(Expected{component:Some("mrc-observe".into()),trace_id:None,request_id:None,operation:None,executable:None},true),selection.clone(),context.clone());
 let mut observation=Observation::begin(descriptor(Expected{component:None,trace_id:None,request_id:None,operation:None,executable:Some(executable.to_string_lossy().into_owned())},false),selection,context.clone());
 let mut command=Command::new(executable);command.args(&args[program+1..]).stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::piped()).process_group(0);
 if program==3{command.env("MRC_ERROR_SOCKET",&args[1]);}
 for n in [libc::SIGINT,libc::SIGTERM,libc::SIGHUP]{if unsafe{libc::signal(n,signal as *const () as libc::sighandler_t)}==libc::SIG_ERR{
  let error=io::Error::last_os_error();let mut facts=Value::Object(mrc_reporting::io_facts(&error));facts["phase"]=json!("register_signal");facts["signal"]=json!(n);
  let _=own(&mut root,&context,"signal_setup_failed","Root signal registration failed",facts,Some(observation.reference()));
  observation.mark_abnormal();let _=observation.finish(true,json!({"started":false}));let _=root.finish(true,json!({"exit_code":1}));return Ok(1);
 }}
 let mut child=match command.spawn(){Ok(c)=>c,Err(e)=>{
  let mut facts=Value::Object(mrc_reporting::io_facts(&e));facts["started"]=json!(false);facts["executable"]=json!(executable.to_string_lossy());
  let _=own(&mut root,&context,"spawn_failed","Root child could not be started",facts,Some(observation.reference()));
  observation.mark_abnormal();let _=observation.finish(true,json!({"started":false}));let _=root.finish(true,json!({"exit_code":1}));return Ok(1);
 }};
 let pid=child.id();let mut pipe=child.stderr.take().expect("piped stderr");let fd=pipe.as_raw_fd();
 let mut failures:Vec<(&str,io::Error)>=Vec::new();
 let flags=unsafe{libc::fcntl(fd,libc::F_GETFL)};
 let nonblocking=if flags<0||unsafe{libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK)}<0 {failures.push(("configure_stderr",io::Error::last_os_error()));false}else{true};
 let mut eof=false;let mut status=None;let mut cleanup_deadline=None;let mut cancel_deadline=None;let mut killed=false;let mut wait_broken=false;let mut read_broken=false;let mut poll_broken=false;let mut buffer=[0;32768];
 loop {
  if nonblocking&&!eof&&!read_broken {
   match pipe.read(&mut buffer){Ok(0)=>eof=true,Ok(n)=>observation.stderr_bytes(&buffer[..n]),Err(e)if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{},Err(e)=>{failures.push(("read_stderr",e));read_broken=true;}}
  }
  let n=SIGNAL.swap(0,Ordering::Relaxed);
  if n!=0&&status.is_none(){
   if unsafe{libc::kill(-(pid as i32),n)}<0 {let e=io::Error::last_os_error();if e.raw_os_error()!=Some(libc::ESRCH){failures.push(("forward_signal",e));}}
   cancel_deadline.get_or_insert_with(||Instant::now()+Duration::from_secs(5));
  }
  // WNOWAIT reserves the process identity until descendant cleanup is signalled.
  let mut exited=false;
  if status.is_none()&&!wait_broken {
   let mut info:libc::siginfo_t=unsafe{std::mem::zeroed()};
   if unsafe{libc::waitid(libc::P_PID,pid,&mut info,libc::WEXITED|libc::WNOHANG|libc::WNOWAIT)}<0 {
    let error=io::Error::last_os_error();if error.kind()!=io::ErrorKind::Interrupted{failures.push(("observe_exit",error));wait_broken=true;}
   }else{exited=unsafe{info.si_pid()}!=0;}
  }
  if !killed&&(exited||!failures.is_empty()||cancel_deadline.is_some_and(|t|Instant::now()>=t)) {
   if unsafe{libc::kill(-(pid as i32),libc::SIGKILL)}<0 {let error=io::Error::last_os_error();if error.raw_os_error()!=Some(libc::ESRCH){failures.push(("settle_process_group",error));}}
   killed=true;cleanup_deadline=Some(Instant::now()+Duration::from_secs(3));
  }
  if exited&&status.is_none(){match child.try_wait(){Ok(Some(value))=>status=Some(value),Ok(None)=>{},Err(error)=>{failures.push(("reap_child",error));wait_broken=true;}}}
  if status.is_some()&&eof{break;}
  if cleanup_deadline.is_some_and(|t|Instant::now()>=t){
   failures.push(("settlement_deadline",io::Error::new(io::ErrorKind::TimedOut,if status.is_none(){"child settlement not confirmed"}else{"child stderr EOF not observed"})));break;
  }
  let mut poll=libc::pollfd{fd:if eof||!nonblocking||read_broken{-1}else{fd},events:libc::POLLIN,revents:0};
  if poll_broken{std::thread::sleep(Duration::from_millis(10));}else if unsafe{libc::poll(&mut poll,1,10)}<0 {let error=io::Error::last_os_error();if error.kind()!=io::ErrorKind::Interrupted{failures.push(("poll_stderr",error));poll_broken=true;}}
 }
 drop(pipe);
 let process=json!({"started":true,"pid":pid,"exit_code":status.as_ref().and_then(|s|s.code()),"signal":status.as_ref().and_then(|s|s.signal()),"settlement_confirmed":status.is_some(),"stderr_eof":eof});
 if status.as_ref().is_none_or(|s|!s.success())||!failures.is_empty(){observation.mark_abnormal();}
 let summary=observation.finish(eof,process.clone());
 let supervision_failed=!failures.is_empty();
 for (phase,error) in failures {
  let mut facts=Value::Object(mrc_reporting::io_facts(&error));facts["phase"]=json!(phase);facts["process"]=process.clone();
  // Delivery failure is sticky; it must not abandon child or archive settlement.
  let _=own(&mut root,&context,"supervision_failed","Root supervision encountered a native failure",facts,Some(summary.observation_ref.clone()));
 }
 if status.as_ref().is_none_or(|s|!s.success())&&summary.terminal_summary.is_none(){let _=own(&mut root,&context,"child_terminated","Child terminated without a usable terminal report",json!({"process":process,"reporting_state":summary.reporting_state,"internal_cause":"unreported"}),Some(summary.observation_ref));}
 let code=if supervision_failed{1}else{status.map(|s|s.code().unwrap_or_else(||128+s.signal().unwrap_or(1))).unwrap_or(1)};
 let _=root.finish(true,json!({"exit_code":code}));Ok(code)
}

fn main()->std::process::ExitCode{let code=match run(){Ok(code)=>code,Err(e)=>{let c=Reporter::new("mrc-observe",env!("CARGO_PKG_VERSION")).context(None,None,None);let rejected=e.kind()==io::ErrorKind::InvalidInput;let r=c.error(if rejected{"invalid_request"}else{"observer_failed"},"Root observer could not complete",mrc_reporting::io_facts(&e),Some(if rejected{protocol::message::ErrorOutcome::Rejected}else{protocol::message::ErrorOutcome::Failed}),false);if r.is_ok(){if rejected{2}else{1}}else{3}}};std::process::ExitCode::from(if mrc_reporting::delivery_failed(){3}else{code.clamp(0,255)as u8})}
