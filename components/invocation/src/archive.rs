//! Bounded archive transport, shared by observers and explicit query clients.
use protocol::error_store::*;
use std::{io::{self,Read,Write},os::{fd::{FromRawFd},unix::net::UnixStream},path::Path,time::{Duration,Instant}};
pub fn connect(path:&Path)->io::Result<UnixStream>{
 protocol::interfaces::runtime_gate::socket(path).map_err(io::Error::other)?;
 let fd=unsafe{libc::socket(libc::AF_UNIX,libc::SOCK_STREAM|libc::SOCK_CLOEXEC|libc::SOCK_NONBLOCK,0)};
 if fd<0{return Err(io::Error::last_os_error());}
 let stream=unsafe{UnixStream::from_raw_fd(fd)};
 let mut addr:libc::sockaddr_un=unsafe{std::mem::zeroed()};addr.sun_family=libc::AF_UNIX as _;
 for(i,b)in path.as_os_str().as_encoded_bytes().iter().enumerate(){addr.sun_path[i]=*b as _;}
 let n=unsafe{libc::connect(fd,(&addr as *const libc::sockaddr_un).cast(),std::mem::size_of_val(&addr)as _)};
 if n<0{let e=io::Error::last_os_error();if e.raw_os_error()!=Some(libc::EINPROGRESS){return Err(e);}
  let mut p=libc::pollfd{fd,events:libc::POLLOUT,revents:0};let start=Instant::now();
  loop{let remaining=Duration::from_secs(5).saturating_sub(start.elapsed());if remaining.is_zero(){return Err(io::Error::new(io::ErrorKind::TimedOut,"archive connect deadline"));}
   let n=unsafe{libc::poll(&mut p,1,remaining.as_millis().min(i32::MAX as u128)as i32)};if n>0{break;}if n<0&&io::Error::last_os_error().kind()!=io::ErrorKind::Interrupted{return Err(io::Error::last_os_error());}}
  let mut error:i32=0;let mut length=std::mem::size_of_val(&error)as libc::socklen_t;
  if unsafe{libc::getsockopt(fd,libc::SOL_SOCKET,libc::SO_ERROR,(&mut error as *mut i32).cast(),&mut length)}<0{return Err(io::Error::last_os_error());}
  if error!=0{return Err(io::Error::from_raw_os_error(error));}
 }
 stream.set_nonblocking(false)?;stream.set_read_timeout(Some(Duration::from_secs(5)))?;stream.set_write_timeout(Some(Duration::from_secs(5)))?;Ok(stream)
}
pub fn read_frame(reader:&mut impl Read,max:usize)->io::Result<Vec<u8>>{
 use std::io::BufRead;
 let mut buffered=io::BufReader::new(reader).take(max as u64+1);
 let mut data=Vec::new();buffered.read_until(b'\n',&mut data)?;
 if data.len()>max{return Err(io::Error::new(io::ErrorKind::InvalidData,"archive frame exceeds bound"));}
 if data.last()!=Some(&b'\n'){return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"incomplete archive frame"));}
 Ok(data)
}

#[derive(Debug)] pub struct Refusal {pub code:String,pub report_id:Option<String>}
impl std::fmt::Display for Refusal {fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{write!(f,"archive refused {}",self.code)}}
impl std::error::Error for Refusal {}
pub fn call(socket:&Path,operation:&str,input:serde_json::Value)->io::Result<serde_json::Value>{
 let mut stream=connect(socket)?;
 exchange(&mut stream,operation,input,REPLY_BYTES)
}
/// Explicit query deadline, including trickling replies; no retries or storage mutations.
pub fn call_with_timeout(socket:&Path,operation:&str,input:serde_json::Value,timeout:Duration)->io::Result<serde_json::Value>{
 let deadline=Instant::now()+timeout;
 let mut stream=PingStream{stream:connect(socket)?,deadline};
 exchange(&mut stream,operation,input,REPLY_BYTES)
}
fn exchange(stream:&mut (impl Read+Write),operation:&str,input:serde_json::Value,reply_limit:usize)->io::Result<serde_json::Value>{
 let request=Request::new(uuid::Uuid::new_v4().to_string(),operation,input).map_err(io::Error::other)?;
 let mut bytes=protocol::codec::encode(&request,REQUEST_BYTES-1).map_err(io::Error::other)?;bytes.push(b'\n');
 stream.write_all(&bytes)?;
 let bytes=read_frame(stream,reply_limit)?;let reply:Reply=protocol::codec::decode(&bytes,reply_limit).map_err(io::Error::other)?;
 match reply{
  Reply::Ok{request_id,result,..}if request_id==request.request_id=>Ok(result),
  Reply::Error{request_id,error,..}if request_id==request.request_id=>Err(io::Error::other(Refusal{code:error.code,report_id:error.report_id})),
  _=>Err(io::Error::new(io::ErrorKind::InvalidData,"archive reply correlation mismatch")),
 }
}

/// One bounded protocol exchange. No retries, writes to storage, or monitoring.
pub fn ping(socket:&Path)->io::Result<()> {ping_with_timeout(socket,Duration::from_secs(5))}
fn ping_with_timeout(socket:&Path,timeout:Duration)->io::Result<()> {
 use protocol::validation::Validate;
 let deadline=Instant::now()+timeout;
 let mut stream=PingStream{stream:connect(socket)?,deadline};
 let result=exchange(&mut stream,"ping",serde_json::json!({}),4096)?;
 let pong:Pong=serde_json::from_value(result).map_err(|error|io::Error::new(io::ErrorKind::InvalidData,error))?;
 pong.validate().map_err(|error|io::Error::new(io::ErrorKind::InvalidData,error))
}
// Enforce one exchange deadline even when a peer trickles a reply. Socket
// timeouts alone would restart the waiting period after every successful read.
struct PingStream {stream:UnixStream,deadline:Instant}
impl PingStream {
 fn remaining(&self)->io::Result<Duration>{self.deadline.checked_duration_since(Instant::now()).filter(|d|!d.is_zero()).ok_or_else(||io::Error::new(io::ErrorKind::TimedOut,"Error ping deadline"))}
}
impl Read for PingStream {
 fn read(&mut self,bytes:&mut [u8])->io::Result<usize>{self.stream.set_read_timeout(Some(self.remaining()?))?;self.stream.read(bytes)}
}
impl Write for PingStream {
 fn write(&mut self,bytes:&[u8])->io::Result<usize>{self.stream.set_write_timeout(Some(self.remaining()?))?;self.stream.write(bytes)}
 fn flush(&mut self)->io::Result<()>{self.stream.flush()}
}

#[cfg(test)]
mod ping_tests {
 use super::*;
 #[test]
 fn a_trickling_reply_cannot_extend_the_ping_deadline(){
  let (client,mut peer)=UnixStream::pair().unwrap();
  let worker=std::thread::spawn(move||{for _ in 0..100{if peer.write_all(b"x").is_err(){break;}std::thread::sleep(Duration::from_millis(10));}});
  let start=Instant::now();
  let mut stream=PingStream{stream:client,deadline:start+Duration::from_millis(100)};
  assert!(read_frame(&mut stream,4096).is_err());drop(stream);
  worker.join().unwrap();assert!(start.elapsed()<Duration::from_secs(2));
 }
}
