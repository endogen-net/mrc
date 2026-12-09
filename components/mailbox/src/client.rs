//! Synchronous public-protocol adapter for composition sites. Never retries.
use protocol::{TraceId, interfaces::mailbox::*};
use std::{io::{self,BufRead,Read,Write},os::unix::net::UnixStream,path::{Path,PathBuf},time::Duration};

#[derive(Clone)] pub struct Client {pub socket:PathBuf}
impl Client {
 pub fn command(&self,trace:TraceId,command:Command)->io::Result<Reply>{
  Ok(self.response(trace,command)?.reply)
 }
 /// Full correlated receipt, including the owner's original error evidence reference.
 pub fn response(&self,trace:TraceId,command:Command)->io::Result<Response>{
  let request=Request{protocol:Protocol::MrcMailbox,version:VERSION,request_id:mrc_reporting::fresh_id().parse().expect("UUID"),trace_id:trace,command};
  let mut bytes=protocol::codec::encode(&request,MAX_FRAME).map_err(io::Error::other)?;bytes.push(b'\n');
  let socket=socket2::Socket::new(socket2::Domain::UNIX,socket2::Type::STREAM,None)?;
  socket.connect_timeout(&socket2::SockAddr::unix(&self.socket)?,Duration::from_secs(5))?;
  let mut stream:UnixStream=socket.into();
  let read_timeout=if matches!(request.command,Command::Retire{..}|Command::Remove{..}){150}else{5};
  stream.set_read_timeout(Some(Duration::from_secs(read_timeout)))?;stream.set_write_timeout(Some(Duration::from_secs(5)))?;
  stream.write_all(&bytes)?;let mut bytes=vec![];
  std::io::BufReader::new(stream).take(MAX_FRAME as u64+1).read_until(b'\n',&mut bytes)?;
  if bytes.last()!=Some(&b'\n'){return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"incomplete mailbox response"));}
  let response:Response=protocol::codec::decode(&bytes,MAX_FRAME).map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"invalid mailbox response; payload excluded"))?;
  if response.request_id!=request.request_id||response.trace_id!=trace{return Err(io::Error::new(io::ErrorKind::InvalidData,"mailbox correlation mismatch"));}
  Ok(response)
 }
}

/// Runtime-owned child lease. EOF on stdin asks the service to clean up and exit.
/// stdout carries one bounded startup result, never consumer messages.
pub struct Process {child:std::process::Child,stopped:bool,_directory:tempfile::TempDir,pub owner:Client,pub consumer:PathBuf}
impl Process {
 pub fn start(binary:&Path)->io::Result<Self>{
  let directory=tempfile::Builder::new().prefix("mrc-mbox-").tempdir()?;
  let socket=directory.path().join("owner.sock");let consumer=directory.path().join("consumer.sock");
  let mut child=std::process::Command::new(binary).arg("--socket").arg(&socket).arg("--consumer-socket").arg(&consumer).arg("--lease-stdin")
   .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::inherit()).spawn()?;
  use std::os::fd::AsRawFd;
  let startup=(||{
   let stdout=child.stdout.as_mut().expect("stdout");
   let mut bytes=vec![];let deadline=std::time::Instant::now()+Duration::from_secs(10);
   loop {
    let remaining=deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero(){return Err(io::Error::new(io::ErrorKind::TimedOut,"mailbox startup deadline"));}
    let mut poll=libc::pollfd{fd:stdout.as_raw_fd(),events:libc::POLLIN,revents:0};
    let result=unsafe{libc::poll(&mut poll,1,remaining.as_millis().min(i32::MAX as u128)as i32)};
    if result<0{let e=io::Error::last_os_error();if e.kind()==io::ErrorKind::Interrupted{continue;}return Err(e);}
    if result==0{continue;}
    let mut byte=[0];if stdout.read(&mut byte)?==0{return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"mailbox exited before readiness"));}
    bytes.push(byte[0]);if bytes.len()>4096{return Err(io::Error::new(io::ErrorKind::InvalidData,"mailbox startup bound"));}if byte[0]==b'\n'{break;}
   }
   let reply:Reply=serde_json::from_slice(&bytes).map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"invalid mailbox startup reply"))?;
   match reply {Reply::Ready{socket_path,consumer_socket} if Path::new(&socket_path)==socket&&Path::new(&consumer_socket)==consumer=>Ok(()),_=>Err(io::Error::new(io::ErrorKind::InvalidData,"mailbox startup addresses differ"))}
  })();
  if let Err(error)=startup{let _=child.kill();let _=child.wait();return Err(error);}
  child.stdout.take();Ok(Self{child,stopped:false,owner:Client{socket},consumer,_directory:directory})
 }
 pub fn stop(&mut self)->io::Result<()>{
  self.child.stdin.take();
  // Do not kill the service halfway through cleanup. Accepted exchanges and
  // SSH cleanup already have their own bounded transport deadlines.
  let status=self.child.wait()?;
  self.stopped=true;
  if status.success(){Ok(())}else{Err(io::Error::other(format!("mailbox exit {status}")))}
 }
}
impl Drop for Process {fn drop(&mut self){if !self.stopped{if let Err(error)=self.stop(){let context=mrc_reporting::Reporter::new("mailbox-client",env!("CARGO_PKG_VERSION")).context(None,None,None);let _=context.error("service_cleanup_failed","Mailbox process cleanup failed",mrc_reporting::io_facts(&error),None,true);}}}}
