//! Public Host and runtime-client contracts. No storage internals or replay.
use super::*;
use serde_json::{Value,json};
use mrc_discovery_protocol::{interfaces::host};
use tokio::io::{AsyncReadExt,AsyncWriteExt};
/// Immediate-owner facts survive io::Error transport without parsing messages.
#[derive(Debug)]
pub(super) struct BoundaryFailure {pub code:String,pub uncertain:bool,pub reports:Vec<String>,pub detail:Option<String>}
impl std::fmt::Display for BoundaryFailure {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        write!(f,"{} (effects uncertain: {})",self.code,self.uncertain)?;
        if let Some(detail)=&self.detail {write!(f,": {detail}")?;} Ok(())
    }
}
impl std::error::Error for BoundaryFailure {}
pub(super) fn boundary(error:&io::Error)->Option<&BoundaryFailure>{error.get_ref()?.downcast_ref()}
pub(super) fn uncertain(error:&io::Error)->bool{!super::store::incompatible(error)&&boundary(error).is_none_or(|e|e.uncertain)}
pub(super) async fn host(config:&Config,trace:TraceId,command:host::Command)->io::Result<host::Reply>{
    let request=host::Request{protocol:host::HostProtocol::MrcHost,version:host::VERSION,request_id:fresh(),trace_id:trace,command};
    let work=async {
        let mut bytes=mrc_discovery_protocol::codec::encode(&request,host::MAX_REQUEST).map_err(native)?;bytes.push(b'\n');
        let mut stream=tokio::net::UnixStream::connect(&config.runtime.host_socket_path).await?;
        stream.write_all(&bytes).await?;
        let mut bytes=Vec::new();stream.take((host::MAX_RESPONSE+2) as u64).read_to_end(&mut bytes).await?;
        if bytes.last()!=Some(&b'\n')||bytes[..bytes.len()-1].contains(&b'\n'){return Err(io::Error::other("invalid Host response frame; mutation effects may be uncertain"));}
        let response:host::Response=mrc_discovery_protocol::codec::decode_detailed(&bytes,host::MAX_RESPONSE+1).map_err(native)?;
        if response.request_id!=request.request_id||response.trace_id!=trace{return Err(io::Error::other("Host response correlation mismatch; mutation effects may be uncertain"));}
        if let host::Reply::Error{code,uncertain}=&response.reply{return Err(io::Error::other(BoundaryFailure{code:code.to_string(),uncertain:*uncertain,reports:response.report_id.into_iter().collect(),detail:None}));}
        if let host::Command::QueueData{command}=&request.command {
            let host::Reply::QueueData{result}=&response.reply else{return Err(io::Error::other("Queue receipt mismatch"));};
            command.validate_result(result).map_err(native)?;
        }
        Ok(response.reply)
    };
    tokio::time::timeout(std::time::Duration::from_secs(config.runtime.timeout_seconds),work).await.map_err(native)?
}
pub(super) async fn accepted(config:&Config,command:host::Command)->io::Result<()>{
    match host(config,fresh(),command).await?{host::Reply::QueueData{result:mrc_discovery_protocol::interfaces::queue::SubmissionResult::Accepted{..}}=>Ok(()),_=>Err(io::Error::other("Queue operation receipt mismatch; effects unconfirmed"))}
}
pub(super) async fn package(config:&Config,queue:&str,id:TraceId)->io::Result<mrc_discovery_protocol::interfaces::queue::QueuedSubmission>{
    let mut bytes=Vec::new();let mut total=None;
    loop {
        match host(config,fresh(),host::Command::QueueData{command:mrc_discovery_protocol::interfaces::queue::SubmissionCommand::QueueRead{queue_id:queue.into(),invocation_id:id,offset:bytes.len(),max_bytes:65536}}).await?{
            host::Reply::QueueData{result:mrc_discovery_protocol::interfaces::queue::SubmissionResult::Bytes{invocation_id,offset,total_bytes,bytes:chunk,handoff:false,..}}
                if invocation_id==id&&offset==bytes.len()&&total_bytes<=host::MAX_REQUEST&&total.is_none_or(|n|n==total_bytes)=>{
                total=Some(total_bytes);bytes.extend(chunk);
                if bytes.len()==total_bytes{break;}
                if bytes.len()==offset{return Err(io::Error::other("Queue package read made no progress"));}
            },_=>return Err(io::Error::other("Queue package read mismatch")),
        }
    }
    let package:mrc_discovery_protocol::interfaces::queue::QueuedSubmission=serde_json::from_slice(&bytes).map_err(native)?;
    package.validate(id).map_err(native)?;
    let _:mrc_discovery_protocol::interfaces::submit::Request=mrc_discovery_protocol::codec::decode_detailed(&serde_json::to_vec(&package.invocation.payload).map_err(native)?,host::MAX_REQUEST).map_err(native)?;
    if package.queue_id!=queue||package.invocation.payload["operation"]!="run"{return Err(io::Error::other("Flow requires an ordinary Run submission in the selected Queue"));}
    Ok(package)
}

pub(super) fn facts(error:&io::Error)->serde_json::Map<String,Value>{
 let mut facts=mrc_reporting::io_facts(error);
 if let Some(boundary)=boundary(error){facts.insert("boundary_code".into(),json!(boundary.code));facts.insert("primary_report_refs".into(),json!(boundary.reports));}facts
}
