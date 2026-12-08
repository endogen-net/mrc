//! Execute-owned Gate client. One exchange and no replay after uncertain delivery.
use protocol::interfaces::runtime_gate::*;
use std::{io,time::Duration};
use tokio::{io::{AsyncBufReadExt,AsyncWriteExt,BufReader},net::UnixStream};
use tokio_util::sync::CancellationToken;
pub async fn invoke(request:AdapterRequest,cancel:&CancellationToken)->io::Result<Reply>{
    let id=request.call.id.clone();
    let context=mrc_reporting::Reporter::new("mrc-runtime-invoke",env!("CARGO_PKG_VERSION")).context(Some(request.call.request.trace_id),Some(id.clone()),Some("invoke".into()));
    let fail=|code:&str,uncertain,error:io::Error|->io::Result<Reply>{
        let mut facts=mrc_reporting::io_facts(&error);facts.insert("socket_path".into(),serde_json::json!(request.socket_path));
        facts.insert("target".into(),serde_json::json!(request.call.target));
        let report=context.error(code,"Runtime Gate exchange could not be completed",facts,None,false)?;
        let mut reply=Reply::failed(id.clone(),code,uncertain);reply.failure.as_mut().unwrap().report_id=Some(report.id().into());Ok(reply)
    };
    if cancel.is_cancelled(){return Ok(Reply::failed(id,"cancelled",false));}
    let stream=tokio::select!{biased;
        r=tokio::time::timeout(Duration::from_secs(IO_SECONDS),UnixStream::connect(&request.socket_path))=>match r{
            Ok(Ok(s))=>s,Ok(Err(e))=>return fail("gate_unavailable",false,e),Err(e)=>return fail("gate_unavailable",false,io::Error::new(io::ErrorKind::TimedOut,e)),
        },
        _=cancel.cancelled()=>return Ok(Reply::failed(id,"cancelled",false)),
    };
    let mut stream=BufReader::new(stream);
    let mut bytes=serde_json::to_vec(&request.call).expect("admitted request");bytes.push(b'\n');
    let exchange=async{
        tokio::time::timeout(Duration::from_secs(IO_SECONDS),stream.get_mut().write_all(&bytes)).await.map_err(|e|io::Error::new(io::ErrorKind::TimedOut,e))??;
        let mut raw=Vec::new();
        loop {
            let b=stream.fill_buf().await?;
            if b.is_empty(){return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"Gate closed before a complete reply"));}
            let end=b.iter().position(|b|*b==b'\n').map(|n|n+1);let n=end.unwrap_or(b.len());
            if raw.len()+n>REPLY_BYTES{return Err(io::Error::new(io::ErrorKind::InvalidData,"Gate reply exceeds declared bound"));}
            raw.extend_from_slice(&b[..n]);stream.consume(n);
            if end.is_some(){break;}
        }
        if !stream.fill_buf().await?.is_empty(){return Err(io::Error::new(io::ErrorKind::InvalidData,"extra Gate reply bytes"));}
        let reply:Reply=protocol::codec::decode(&raw,REPLY_BYTES).map_err(|e|io::Error::new(io::ErrorKind::InvalidData,e))?;
        if reply.id!=id{return Err(io::Error::new(io::ErrorKind::InvalidData,"Gate reply request ID mismatch"));}Ok(reply)
    };
    tokio::select!{biased;
        result=exchange=>match result{Ok(r)=>Ok(r),Err(e)=>fail("gate_exchange_lost",true,e)},
        _=cancel.cancelled()=>fail("gate_exchange_lost",true,io::Error::new(io::ErrorKind::Interrupted,"cancelled after connecting; remote settlement unconfirmed")),
    }
}
