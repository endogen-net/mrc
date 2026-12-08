//! Narrow process seam for independent runtime tools; no tool discovery or model logic.
use protocol::interfaces::runtime_gate::*;
use std::io;
use tokio::io::{AsyncReadExt,AsyncWriteExt};
use tokio_util::sync::CancellationToken;
fn failure(code:&str,error:&io::Error,outcome:protocol::message::ErrorOutcome)->i32 {
    let context=mrc_reporting::Reporter::new("mrc-runtime-invoke",env!("CARGO_PKG_VERSION")).context(None,None,None);
    if context.error(code,"Required adapter exchange failed",mrc_reporting::io_facts(error),Some(outcome),false).is_err(){return 3;}
    match outcome {protocol::message::ErrorOutcome::Rejected=>2,protocol::message::ErrorOutcome::DeliveryFailed=>3,_=>1}
}
async fn deliver(bytes:&[u8])->io::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(IO_SECONDS),async {
        let mut stdout=tokio::io::stdout();stdout.write_all(bytes).await?;stdout.flush().await
    }).await.map_err(|e|io::Error::new(io::ErrorKind::TimedOut,e))?
}
fn main(){
    let runtime=match tokio::runtime::Builder::new_multi_thread().enable_all().build(){Ok(runtime)=>runtime,Err(error)=>std::process::exit(failure("runtime_start_failed",&error,protocol::message::ErrorOutcome::Failed))};
    runtime.block_on(main_async());
    runtime.shutdown_timeout(std::time::Duration::from_millis(100));
}
async fn main_async(){
    mrc_reporting::instance_id();
    let args=std::env::args().skip(1).collect::<Vec<_>>();
    let early=if args==["describe","--json"]{Some(format!("{}\n",serde_json::json!({"component":"mrc-runtime-invoke","request":schema::<AdapterRequest>(),"response":schema::<Reply>(),"messages":protocol::execution::ReportStream::new()})))}
    else if args==["--help"]{Some("mrc-runtime-invoke invoke < one-LF-framed-adapter-request\n".into())}
    else if args==["--version"]{Some(format!("mrc-runtime-invoke {}\n",env!("CARGO_PKG_VERSION")))}else{None};
    if let Some(text)=early {if let Err(e)=deliver(text.as_bytes()).await {std::process::exit(failure("output_delivery_failed",&e,protocol::message::ErrorOutcome::DeliveryFailed));}return;}
    if args!=["invoke"]{std::process::exit(failure("invalid_cli",&io::Error::new(io::ErrorKind::InvalidInput,"expected invoke"),protocol::message::ErrorOutcome::Rejected));}
    let cancel=CancellationToken::new();
    let signals=(||{Ok::<_,io::Error>((tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?))})();
    let (mut term,mut interrupt)=match signals{Ok(s)=>s,Err(e)=>{std::process::exit(failure("signal_setup_failed",&e,protocol::message::ErrorOutcome::Failed));}};
    let work=async{
        let mut bytes=Vec::new();
        match tokio::time::timeout(std::time::Duration::from_secs(IO_SECONDS),tokio::io::stdin().take((REQUEST_BYTES+1) as u64).read_to_end(&mut bytes)).await {
            Ok(Ok(_))=>{},Ok(Err(e))=>return failure("input_read_failed",&e,protocol::message::ErrorOutcome::Failed),
            Err(e)=>return failure("input_read_failed",&io::Error::new(io::ErrorKind::TimedOut,e),protocol::message::ErrorOutcome::Failed),
        }
        if bytes.last()!=Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n'){return failure("input_framing_failed",&io::Error::new(io::ErrorKind::InvalidData,"expected exactly one newline-terminated request"),protocol::message::ErrorOutcome::Rejected);}
        let request:AdapterRequest=match protocol::codec::decode_detailed(&bytes,REQUEST_BYTES){Ok(r)=>r,Err(e)=>return failure("invalid_request",&io::Error::new(io::ErrorKind::InvalidData,e),protocol::message::ErrorOutcome::Rejected)};
        let reply=match mrc_execute::gate_adapter::invoke(request,&cancel).await {Ok(r)=>r,Err(_)=>return 3};
        let mut raw=serde_json::to_vec(&reply).expect("reply");raw.push(b'\n');
        match deliver(&raw).await {Ok(())=>0,Err(e)=>failure("output_delivery_failed",&e,protocol::message::ErrorOutcome::DeliveryFailed)}
    };tokio::pin!(work);
    let code=tokio::select!{biased;r=&mut work=>r,_=term.recv()=>{cancel.cancel();work.await},_=interrupt.recv()=>{cancel.cancel();work.await}};
    std::process::exit(code);
}
