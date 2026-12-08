use clap::Parser;
use std::io::{self,Write};
#[derive(Parser)]
#[command(name="mrc-mailbox",about="Runtime-managed live-instance mailbox service")]
struct Options {
 #[arg(long)] socket:std::path::PathBuf,
 #[arg(long)] consumer_socket:std::path::PathBuf,
 /// Exit and clean up when the runtime closes stdin. No replay on restart.
 #[arg(long)] lease_stdin:bool,
}
#[tokio::main]
async fn main(){
 if let Err(error)=mrc_invocation::observation::initialize("mrc-mailbox",env!("CARGO_PKG_VERSION")){std::process::exit(error);}
 let result=run().await;
 if let Err(error)=result{
  let c=mrc_reporting::Reporter::new("mrc-mailbox",env!("CARGO_PKG_VERSION")).context(None,None,None);
  let _=c.error("service_failed","Mailbox service failed",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::Failed),true);std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});
 }
 if mrc_reporting::delivery_failed(){std::process::exit(3);}
}
async fn run()->io::Result<()>{
 if std::env::args().skip(1).collect::<Vec<_>>()==["describe","--json"]{
  use protocol::interfaces::mailbox::{Request,Response,VERSION};
  return writeln!(io::stdout().lock(),"{}",serde_json::json!({"service":"mrc-mailbox","protocol":"mrc-mailbox","version":VERSION,"request":protocol::schemas::generated::<Request>(),"response":protocol::schemas::generated::<Response>()}));
 }
 let options=Options::parse();let service=mrc_mailbox::service::Service::bind(&options.socket,&options.consumer_socket)?;
 let stop=tokio_util::sync::CancellationToken::new();
 let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
 let lease=if options.lease_stdin{Some(lease_fd()?)}else{None};
 let ready=service.ready();let output=(||{let mut stdout=io::stdout().lock();writeln!(stdout,"{}",serde_json::to_string(&ready)?)?;stdout.flush()})();
 if output.is_err(){stop.cancel();}
 let stopped=async {
  tokio::select!{
   result=tokio::signal::ctrl_c()=>result,
   _=term.recv()=>Ok(()),
   result=lease_eof(lease.as_ref()),if lease.is_some()=>result,
  }
 };
 let server=service.serve(stop.clone());tokio::pin!(server);tokio::pin!(stopped);
 let result=tokio::select!{result=&mut server=>result,result=&mut stopped=>{stop.cancel();let serving=server.await;result.and(serving)}};
 output.and(result)
}
// A blocking stdin reader cannot be cancelled while the lease is open.
fn lease_fd()->io::Result<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>>{
 let flags=unsafe{libc::fcntl(0,libc::F_GETFL)};if flags<0{return Err(io::Error::last_os_error());}
 if unsafe{libc::fcntl(0,libc::F_SETFL,flags|libc::O_NONBLOCK)}<0{return Err(io::Error::last_os_error());}
 let owned=unsafe{std::os::fd::BorrowedFd::borrow_raw(0)}.try_clone_to_owned()?;
 // SAFETY: AsyncFd exclusively owns this duplicate; it is never closed or
 // replaced while registered, and all reads use its readiness guard.
 Ok(unsafe{tokio::io::unix::AsyncFd::register(owned)}?)
}
async fn lease_eof(fd:Option<&tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>>)->io::Result<()>{
 let fd=fd.expect("lease selected");
 loop {
  let mut readiness=fd.readable().await?;
  match readiness.try_io(|_|{
   let mut byte=[0u8];let read=unsafe{libc::read(std::os::fd::AsRawFd::as_raw_fd(fd.get_ref()),byte.as_mut_ptr().cast(),1)};
   if read<0{Err(io::Error::last_os_error())}else if read==0{Ok(())}else{Err(io::Error::new(io::ErrorKind::InvalidData,"mailbox lease accepts EOF only"))}
  }){Ok(result)=>return result,Err(_)=>continue}
 }
}
