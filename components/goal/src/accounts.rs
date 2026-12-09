//! Goal-owned account selection through Auth's public executable protocol.
use crate::error::{Error,Result};
use std::{io::{self,Read,Write},os::fd::AsRawFd,process::{Command,Stdio},time::{Instant,Duration}};
use mrc_discovery_protocol::component;
use mrc_wire_provider::auth;
fn nonblocking(fd:i32)->io::Result<()> {
 let flags=unsafe{libc::fcntl(fd,libc::F_GETFL)};
 if flags<0||unsafe{libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK)}<0{return Err(io::Error::last_os_error());}Ok(())
}
fn fault(error:io::Error,phase:&str)->Error {Error::new("dependency_error","Auth exchange failed").native(error).phase(phase)}
pub(crate) fn auth_accounts(command:&std::ffi::OsStr,directory:&std::path::Path)->Result<Vec<auth::AccountStatus>> {
 let trace_id=mrc_reporting::fresh_id().parse().expect("UUID");let request_id=mrc_reporting::fresh_id();
 let request=auth::Request(component::Request { mailbox:None,protocol:component::ComponentProtocol::Component,version:1,trace_id,request_id:Some(request_id.clone()),operation:"status".into(),input:auth::Input::Empty(auth::Empty{}),config:auth::Config{directory:directory.display().to_string()},output_targets:vec![],result_delivery:Default::default()});
 let mut bytes=mrc_discovery_protocol::codec::encode(&request,auth::MAX_REQUEST_BYTES)?;bytes.push(b'\n');
 let mut observer=mrc_invocation::observation::for_request("mrc-goal",env!("CARGO_PKG_VERSION"),mrc_discovery_protocol::error_store::Expected {component:Some("mrc-auth".into()),executable:Some(command.to_string_lossy().into_owned()),trace_id:Some(trace_id),request_id:Some(request_id.clone()),operation:Some("status".into())},false).map_err(|e|fault(e,"observer configuration"))?;
 let reference=observer.reference();
 let mut child=match Command::new(command).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn(){Ok(c)=>c,Err(e)=>{
  observer.mark_abnormal();observer.finish(true,serde_json::json!({"spawned":false}));let mut error=fault(e,"spawn");error.dependencies.push(reference);return Err(error);
 }};
 let mut stdin=Some(child.stdin.take().expect("piped stdin"));let mut stdout=child.stdout.take().expect("piped stdout");let mut stderr=child.stderr.take().expect("piped stderr");
 let mut eof=false;let mut out_eof=false;let mut status=None;let mut output=Vec::new();let mut written=0;let mut buffer=[0;8192];
 let result=(||->Result<()> {
  for fd in [stdin.as_ref().unwrap().as_raw_fd(),stdout.as_raw_fd(),stderr.as_raw_fd()] {nonblocking(fd).map_err(|e|fault(e,"pipe configuration"))?;}
  let deadline=Instant::now()+Duration::from_secs(60);
  loop {
   if Instant::now()>=deadline{return Err(fault(io::Error::new(io::ErrorKind::TimedOut,"Auth exchange deadline"),"exchange"));}
   if crate::session::cancelled(){return Err(Error::new("cancelled","Account listing cancelled"));}
   if let Some(pipe)=&mut stdin {match pipe.write(&bytes[written..]) {
    Ok(0)=>return Err(fault(io::Error::new(io::ErrorKind::WriteZero,"Auth request write returned zero"),"stdin")),
    Ok(n)=>{written+=n;if written==bytes.len(){stdin=None;}},
    Err(e) if matches!(e.kind(),io::ErrorKind::Interrupted|io::ErrorKind::WouldBlock)=>(),Err(e)=>return Err(fault(e,"stdin")),
   }}
   if !out_eof {match stdout.read(&mut buffer){Ok(0)=>out_eof=true,Ok(n)=>{
    if output.len()+n>auth::MAX_RESPONSE_BYTES{return Err(Error::new("dependency_error","Auth response exceeded its declared limit"));}output.extend_from_slice(&buffer[..n]);
   },Err(e) if matches!(e.kind(),io::ErrorKind::Interrupted|io::ErrorKind::WouldBlock)=>(),Err(e)=>return Err(fault(e,"stdout")),}}
   if !eof {match stderr.read(&mut buffer){Ok(0)=>eof=true,Ok(n)=>observer.stderr_bytes(&buffer[..n]),Err(e) if matches!(e.kind(),io::ErrorKind::Interrupted|io::ErrorKind::WouldBlock)=>(),Err(e)=>return Err(fault(e,"stderr")),}}
   if status.is_none(){status=child.try_wait().map_err(|e|fault(e,"wait"))?;}
   if status.is_some()&&eof&&out_eof{return Ok(());}
   std::thread::sleep(Duration::from_millis(5));
  }
 })();
 let mut failure=result.err();
 if failure.is_some(){
  if status.is_none(){if let Err(e)=child.kill(){let next=fault(e,"kill");if let Some(error)=&mut failure{error.prior.push(next);error.uncertain=true;}}}
  let deadline=Instant::now()+Duration::from_secs(3);
  while Instant::now()<deadline&&(!eof||status.is_none()) {
   if !eof {
    // Pipe configuration may itself have failed. Poll before reading so cleanup
    // never relies on a nonblocking flag that was not successfully established.
    let mut ready=libc::pollfd{fd:stderr.as_raw_fd(),events:libc::POLLIN,revents:0};
    let n=unsafe{libc::poll(&mut ready,1,0)};
    if n<0 {let native=io::Error::last_os_error();if native.kind()!=io::ErrorKind::Interrupted{if let Some(error)=&mut failure{error.prior.push(fault(native,"poll stderr cleanup"));}break;}}
    if n>0{match stderr.read(&mut buffer){Ok(0)=>eof=true,Ok(n)=>observer.stderr_bytes(&buffer[..n]),Err(e)if matches!(e.kind(),io::ErrorKind::Interrupted|io::ErrorKind::WouldBlock)=>(),Err(e)=>{if let Some(error)=&mut failure{error.prior.push(fault(e,"stderr cleanup"));}break;}}}
   }
   if status.is_none(){match child.try_wait(){Ok(s)=>status=s,Err(e)=>{if let Some(error)=&mut failure{error.prior.push(fault(e,"cleanup wait"));error.uncertain=true;}break;}}}
   std::thread::sleep(Duration::from_millis(5));
  }
  if status.is_none(){if let Some(error)=&mut failure{error.uncertain=true;error.prior.push(fault(io::Error::new(io::ErrorKind::TimedOut,"Auth settlement unconfirmed"),"cleanup"));}}
  observer.mark_abnormal();
 }
 let observed=observer.finish(eof,serde_json::json!({"spawned":true,"exit_code":status.and_then(|s|s.code()),"settled":status.is_some()}));
 let finish=|mut error:Error|{error.dependencies.push(reference.clone());if let Some(t)=&observed.terminal_summary{error.causes.push(t.report_id.clone());}error};
 if let Some(error)=failure{return Err(finish(error));}
 let terminal=observed.terminal_for("mrc-auth",trace_id,Some(&request_id),status.and_then(|s|s.code())).map_err(|_|finish(Error::new("dependency_error","Auth reporting or settlement is invalid")))?;
 if terminal.is_some(){return Err(finish(Error::new("dependency_error","Auth account listing failed")));}
 if output.last()!=Some(&b'\n'){return Err(finish(Error::new("dependency_error","Unterminated Auth product")));}
 let product:component::Product<auth::StatusResult>=mrc_discovery_protocol::codec::decode(&output,auth::MAX_RESPONSE_BYTES).map_err(|e|finish(Error::from(e)))?;
 if product.trace_id!=trace_id||product.request_id.as_deref()!=Some(&request_id){return Err(finish(Error::new("dependency_error","Auth response correlation mismatch")));}
 Ok(product.result.accounts)
}
