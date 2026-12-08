//! OpenSSH transport owner. No reconnect/replay and no successful-operation log.
//! Control clients are external commands: their ordinary stderr is used only on
//! failure. A master runs with LogLevel=ERROR; its diagnostics stream as evidence.
use protocol::interfaces::ssh::Export;
use std::{io::{self,Write},path::Path,process::{Stdio,ExitStatus},time::Duration};
use std::os::unix::process::ExitStatusExt;
use tokio::{process::{Child,Command},io::AsyncReadExt};
use mrc_reporting::{Context,report::{Attachment,Representation,EndedBy}};
use serde_json::json;
pub struct Forward {child:Child,config:Export,exit_status:Option<ExitStatus>,remote_directory:Option<String>,context:Context,diagnostics:Option<tokio::task::JoinHandle<io::Result<()>>>}
fn command(e:&Export)->Command{
 let mut command=Command::new(&e.ssh_binary);
 command.arg("-F").arg(&e.config_file).arg("-S").arg(&e.control_path)
  .args(["-o","BatchMode=yes","-o","ForkAfterAuthentication=no","-o","StrictHostKeyChecking=yes","-o","ForwardAgent=no","-o","ExitOnForwardFailure=yes","-o","ConnectTimeout=10","-o","LogLevel=ERROR"])
  .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);command
}
fn native(context:&Context,e:&Export,phase:&str,error:&io::Error){
 let mut facts=mrc_reporting::io_facts(error);facts.extend(json!({"phase":phase,"executable":e.ssh_binary,"destination":e.destination,"control_path":e.control_path,"provenance":"ssh_transport"}).as_object().unwrap().clone());
 let _=context.error("ssh_transport_failed","SSH transport operation failed",facts,None,false);
}
fn outcome(context:&Context,e:&Export,phase:&str,status:Option<ExitStatus>,bytes:&[u8],complete:bool)->io::Result<()> {
 let facts=json!({"phase":phase,"executable":e.ssh_binary,"destination":e.destination,"exit_code":status.and_then(|s|s.code()),"signal":status.and_then(|s|s.signal()),"provenance":if phase=="remote_namespace"{"origin_unconfirmed"}else{"ssh_transport"},"exit_255_ambiguous":status.and_then(|s|s.code())==Some(255)});
 let mut header=context.header(mrc_reporting::report::Level::Error,mrc_reporting::report::Disposition::Observation,"ssh_command_failed","SSH command did not complete successfully",facts.as_object().unwrap().clone())?;
 if !bytes.is_empty(){header.attachments=Some(vec![Attachment{name:"stderr".into(),source:"ssh.stderr".into(),media_type:"application/octet-stream".into(),representation:Representation::ObservedBytes,transformations:None}]);}
 let mut report=context.emit(header)?;
 if !bytes.is_empty(){let mut evidence=report.attachment("stderr")?;evidence.write_all(bytes)?;evidence.finish(complete,if complete{EndedBy::Eof}else{EndedBy::ReadFailure},Some(bytes.len()as u64))?;}Ok(())
}
// Exactly one current external command result is buffered. It is discarded after
// success; no previous command output, retry history, file spool or ring exists.
async fn external(mut command:Command,e:&Export,context:&Context,phase:&str,deadline:Duration)->io::Result<ExitStatus>{
 let mut child=command.process_group(0).spawn().map_err(|error|{native(context,e,"spawn_ssh",&error);error})?;
 let mut stderr=child.stderr.take().expect("piped stderr");let mut bytes=Vec::new();let mut eof=false;let mut fault=None;
 let result=tokio::time::timeout(deadline,async {
  let (status,read)=tokio::join!(child.wait(),async{stderr.read_to_end(&mut bytes).await});
  match read {Ok(_)=>eof=true,Err(error)=>{native(context,e,"read_ssh_stderr",&error);fault=Some(error);}}
  status
 }).await;
 let status=match result {
  Ok(Ok(status))=>Some(status),
  Ok(Err(error))=>{native(context,e,"wait_ssh",&error);fault=Some(error);None},
  Err(_)=>{let error=io::Error::new(io::ErrorKind::TimedOut,"SSH command acknowledgement deadline");native(context,e,phase,&error);fault=Some(error);None},
 };
 let status=if status.is_none(){
  if let Some(pid)=child.id(){if unsafe{libc::kill(-(pid as i32),libc::SIGKILL)}!=0 {let error=io::Error::last_os_error();if error.raw_os_error()!=Some(libc::ESRCH){native(context,e,"kill_ssh",&error);}}}
  // Keep the stderr owner alive during bounded reap/drain.
  match tokio::time::timeout(Duration::from_secs(3),async {let (status,read)=tokio::join!(child.wait(),stderr.read_to_end(&mut bytes));if read.is_ok(){eof=true;}else if let Err(error)=read{native(context,e,"drain_ssh_stderr",&error);}status}).await{
   Ok(Ok(status))=>Some(status),Ok(Err(error))=>{native(context,e,"reap_ssh",&error);None},Err(_)=>{native(context,e,"settle_ssh",&io::Error::new(io::ErrorKind::TimedOut,"SSH settlement unconfirmed"));None}
  }
 }else{status};
 if let Some(status)=status {if !status.success()||fault.is_some(){let _=outcome(context,e,phase,Some(status),&bytes,eof);}if let Some(error)=fault{return Err(error);}Ok(status)}
 else{let _=outcome(context,e,phase,None,&bytes,eof);Err(fault.unwrap_or_else(||io::Error::other("SSH settlement unconfirmed")))}
}
async fn control(e:&Export,args:&[&str],seconds:Duration,context:&Context)->io::Result<ExitStatus>{let mut child=command(e);child.args(args).arg(&e.destination);external(child,e,context,"ssh_control",seconds).await}
async fn master_diagnostics(mut stderr:tokio::process::ChildStderr,context:Context,config:Export)->io::Result<()> {
 let mut attachment=None;let mut count=0;let mut buffer=[0;32768];let mut delivery_error=None;
 loop {match stderr.read(&mut buffer).await {
  Ok(0)=>{if let Some(writer)=attachment{let writer:mrc_reporting::EvidenceWriter=writer;if let Err(error)=writer.finish(true,EndedBy::Eof,Some(count)){delivery_error.get_or_insert(error);}}return delivery_error.map_or(Ok(()),Err);},
  Ok(n)=>{
   count+=n as u64;if delivery_error.is_some(){continue;}
   let result=(||->io::Result<()>{
    if attachment.is_none(){let mut header=context.header(mrc_reporting::report::Level::Error,mrc_reporting::report::Disposition::Observation,"ssh_transport_diagnostic","OpenSSH reported a transport error",json!({"provenance":"ssh_transport","executable":config.ssh_binary,"destination":config.destination,"log_level":"ERROR"}).as_object().unwrap().clone())?;
     header.attachments=Some(vec![Attachment{name:"stderr".into(),source:"ssh.master.stderr".into(),media_type:"application/octet-stream".into(),representation:Representation::ObservedBytes,transformations:None}]);attachment=Some(context.emit(header)?.attachment("stderr")?);}
    attachment.as_mut().unwrap().write_all(&buffer[..n])
   })();
   if let Err(error)=result{delivery_error=Some(error);attachment=None;}
  },
  Err(error)=>{if let Some(writer)=attachment{let _=writer.finish(false,EndedBy::ReadFailure,Some(count));}native(&context,&config,"read_master_stderr",&error);return Err(delivery_error.unwrap_or(error));}
 }}
}

impl Forward {
 pub async fn start(e:&Export,local:&Path,context:Context)->io::Result<Self>{
  Self::start_inner(e,local,context,true).await
 }
 async fn start_inner(e:&Export,local:&Path,context:Context,fixed:bool)->io::Result<Self>{
  if local.as_os_str().as_encoded_bytes().contains(&b':')||e.remote_socket.as_os_str().as_encoded_bytes().contains(&b':'){return Err(io::Error::other("colon not supported in SSH socket paths"));}
  use std::os::unix::fs::MetadataExt;
  let m=std::fs::symlink_metadata(e.control_path.parent().ok_or_else(||io::Error::other("control parent required"))?).map_err(|error|{native(&context,e,"inspect_control_directory",&error);error})?;
  if !m.is_dir()||m.uid()!=unsafe{libc::geteuid()}||m.mode()&0o077!=0{return Err(io::Error::other("SSH control directory must be private"));}
  let _control_lock = if fixed {
   use std::os::{fd::AsRawFd,unix::fs::OpenOptionsExt};
   let mut lock_path=e.control_path.as_os_str().to_owned();
   lock_path.push(".mrc-lock");
   let lock=std::fs::OpenOptions::new().write(true).create(true).truncate(false)
    .custom_flags(libc::O_NOFOLLOW).mode(0o600).open(lock_path)?;
   if unsafe {libc::flock(lock.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)}!=0{return Err(io::Error::last_os_error());}
   crate::unix_socket::reclaim(&e.control_path)?;
   Some(lock)
  } else {None};
  let mut child=command(e).args(["-M","-N","-T","-o","ControlPersist=no","-o","ControlMaster=yes"]).arg(&e.destination).process_group(0).spawn().map_err(|error|{native(&context,e,"spawn_master",&error);error})?;
  let diagnostics=tokio::spawn(master_diagnostics(child.stderr.take().expect("piped stderr"),context.clone(),e.clone()));
  let mut forward=Self{child,config:e.clone(),exit_status:None,remote_directory:None,context,diagnostics:Some(diagnostics)};
  let ready=async{
   let deadline=tokio::time::Instant::now()+Duration::from_secs(15);
   loop {if !forward.alive(){return Err(io::Error::other("SSH master exited before acknowledgement"));}
    let status=control(e,&["-O","check"],deadline.saturating_duration_since(tokio::time::Instant::now()),&forward.context).await?;
    if status.success(){break;}if tokio::time::Instant::now()>=deadline{return Err(io::Error::new(io::ErrorKind::TimedOut,"SSH setup deadline"));}tokio::time::sleep(Duration::from_millis(20)).await;
   }
   let spec=format!("{}:{}",e.remote_socket.display(),local.display());
   if !control(e,&["-O","forward","-R",&spec],Duration::from_secs(10),&forward.context).await?.success(){return Err(io::Error::other("SSH forward rejected"));}Ok(())
  }.await;
  if let Err(error)=ready {native(&forward.context,e,"setup_forward",&error);let _=forward.stop().await;return Err(error);}Ok(forward)
 }
 pub async fn acknowledged(&mut self)->bool{self.alive()&&matches!(control(&self.config,&["-O","check"],Duration::from_secs(2),&self.context).await,Ok(status)if status.success())}
 /// Status of the owned child if its exit has been observed locally.
 pub fn observed_exit(&self)->Option<ExitStatus>{self.exit_status}
 pub fn alive(&mut self)->bool{
  if self.exit_status.is_some()||mrc_reporting::delivery_failed(){return false;}match self.child.try_wait(){Ok(None)=>true,Ok(Some(status))=>{self.exit_status=Some(status);let _=outcome(&self.context,&self.config,"master_exit",Some(status),&[],true);false},Err(error)=>{native(&self.context,&self.config,"poll_master",&error);false}}
 }
 pub async fn stop(&mut self)->io::Result<()>{
  let mut result=self.stop_transport().await;
  if let Some(mut diagnostics)=self.diagnostics.take(){match tokio::time::timeout(Duration::from_secs(3),&mut diagnostics).await {
   Ok(Ok(Ok(())))=>{},Ok(Ok(Err(error)))=>{if result.is_ok(){result=Err(error);}},
   Ok(Err(error))=>{let error=io::Error::other(error);native(&self.context,&self.config,"join_master_diagnostics",&error);if result.is_ok(){result=Err(error);}},
   Err(_)=>{diagnostics.abort();let _=diagnostics.await;let error=io::Error::new(io::ErrorKind::TimedOut,"master diagnostics EOF unconfirmed; attachment may be incomplete");native(&self.context,&self.config,"drain_master_diagnostics",&error);if result.is_ok(){result=Err(error);}}
  }}
  if let Some(directory)=&self.remote_directory{match remote(&self.config,&format!("rm -f -- '{directory}/socket.sock' && rmdir -- '{directory}'"),&self.context).await{Ok(())=>self.remote_directory=None,Err(error)=>{native(&self.context,&self.config,"remote_directory_cleanup",&error);if result.is_ok(){result=Err(error);}}}}
  result
 }
 async fn stop_transport(&mut self)->io::Result<()>{
  if self.exit_status.is_some(){return Ok(());}
  if matches!(control(&self.config,&["-O","exit"],Duration::from_secs(2),&self.context).await,Ok(s)if s.success()){
   match tokio::time::timeout(Duration::from_secs(2),self.child.wait()).await{Ok(Ok(status))=>{self.exit_status=Some(status);return Ok(());},Ok(Err(error))=>native(&self.context,&self.config,"wait_master_shutdown",&error),Err(_)=>{}}
  }
  if let Some(pid)=self.child.id(){if unsafe{libc::kill(-(pid as i32),libc::SIGKILL)}!=0 {let error=io::Error::last_os_error();if error.raw_os_error()!=Some(libc::ESRCH){native(&self.context,&self.config,"kill_master",&error);return Err(error);}}}
  match tokio::time::timeout(Duration::from_secs(3),self.child.wait()).await{Ok(Ok(status))=>self.exit_status=Some(status),Ok(Err(error))=>{native(&self.context,&self.config,"reap_master",&error);return Err(error);},Err(_)=>{let error=io::Error::new(io::ErrorKind::TimedOut,"SSH settlement uncertain");native(&self.context,&self.config,"settle_master",&error);return Err(error);}}
  let error=io::Error::other("SSH forced shutdown; remote listener cleanup unconfirmed");native(&self.context,&self.config,"forced_master_shutdown",&error);Err(error)
 }
}
pub async fn allocated(connection:&protocol::interfaces::ssh::Connection,directory:&Path,local:&Path,context:Context)->io::Result<(Export,Forward)>{
 use protocol::validation::Validate;connection.validate().map_err(io::Error::other)?;
 let name=uuid::Uuid::new_v4().simple().to_string();let remote_directory=format!("/tmp/mrc-forward-{name}");
 let config=Export{ssh_binary:connection.ssh_binary.clone(),destination:connection.destination.clone(),config_file:connection.config_file.clone(),control_path:directory.join(format!("ssh-{name}")),remote_socket:format!("{remote_directory}/socket.sock").into()};config.validate().map_err(io::Error::other)?;
 remote(&config,&format!("umask 077; mkdir -- '{remote_directory}'"),&context).await?;
 match Forward::start_inner(&config,local,context.clone(),false).await{Ok(mut forward)=>{forward.remote_directory=Some(remote_directory);Ok((config,forward))},Err(error)=>{let _=remote(&config,&format!("rmdir -- '{remote_directory}'"),&context).await;Err(error)}}
}
async fn remote(config:&Export,script:&str,context:&Context)->io::Result<()>{
 let mut command=Command::new(&config.ssh_binary);command.arg("-F").arg(&config.config_file)
  .args(["-o","BatchMode=yes","-o","StrictHostKeyChecking=yes","-o","ForwardAgent=no","-o","ConnectTimeout=10","-o","ControlMaster=no","-o","ControlPath=none","-o","LogLevel=ERROR","-T"])
  .arg(&config.destination).arg(script).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
 if external(command,config,context,"remote_namespace",Duration::from_secs(15)).await?.success(){Ok(())}else{Err(io::Error::other("remote forwarding namespace operation rejected"))}
}

#[cfg(test)] mod tests {
 use super::*;use std::sync::{Arc,Mutex};use base64::Engine;
 #[derive(Clone)]struct Capture(Arc<Mutex<Vec<u8>>>);impl Write for Capture{fn write(&mut self,bytes:&[u8])->io::Result<usize>{self.0.lock().unwrap().extend_from_slice(bytes);Ok(bytes.len())}fn flush(&mut self)->io::Result<()>{Ok(())}}
 fn fixture()->(Export,Context,Capture){let capture=Capture(Default::default());let context=mrc_reporting::Reporter::with_writer("mrc-runtime-gate","test",capture.clone()).context(None,None,Some("ssh_test".into()));(Export{ssh_binary:"/bin/sh".into(),destination:"synthetic-host".into(),config_file:"/synthetic/config".into(),control_path:"/synthetic/control".into(),remote_socket:"/synthetic/socket".into()},context,capture)}
 #[test]fn successful_control_output_is_discarded(){let(config,context,capture)=fixture();let mut command=Command::new("/bin/sh");command.args(["-c","printf 'Master running' >&2"]).stderr(Stdio::piped());let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();assert!(runtime.block_on(external(command,&config,&context,"ssh_control",Duration::from_secs(2))).unwrap().success());assert!(capture.0.lock().unwrap().is_empty());}
 #[test]fn failed_remote_command_retains_binary_evidence_and_ambiguous_provenance(){let(config,context,capture)=fixture();let mut command=Command::new("/bin/sh");command.args(["-c","head -c 262144 /dev/zero >&2; exit 255"]).stderr(Stdio::piped());let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();assert_eq!(runtime.block_on(external(command,&config,&context,"remote_namespace",Duration::from_secs(2))).unwrap().code(),Some(255));let data=capture.0.lock().unwrap();let mut evidence=Vec::new();let mut ended=false;for bytes in data.split(|b|*b==b'\n').filter(|b|!b.is_empty()){assert!(bytes.len()<protocol::report::FRAME_BYTES);let frame:protocol::report::Frame=protocol::codec::decode(bytes,protocol::report::FRAME_BYTES).unwrap();match frame{protocol::report::Frame::Report(header)=>{assert_eq!(header.facts["provenance"],"origin_unconfirmed");assert_eq!(header.facts["exit_255_ambiguous"],true);},protocol::report::Frame::Evidence(chunk)=>{assert_eq!(chunk.offset,evidence.len()as u64);evidence.extend(base64::engine::general_purpose::STANDARD.decode(chunk.data_base64).unwrap());},protocol::report::Frame::End(end)=>{assert!(end.source_complete);assert_eq!(end.bytes_emitted,262144);ended=true;}}}assert!(ended);assert_eq!(evidence,vec![0;262144]);}
}
