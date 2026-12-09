//! Bounded, one-shot Unix-socket exchanges; no reconnect/replay.
use crate::{fresh, native};
use mrc_wire_automation::cron::*;
use mrc_wire_host::host;
use protocol::validation::Validate;
use serde::{Serialize, de::DeserializeOwned};
use std::{io, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug)]
pub struct Failure { pub error: io::Error, pub effects_uncertain: bool, pub report_id: Option<String> }
impl std::fmt::Display for Failure { fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result { write!(f,"{} (effects uncertain: {})",self.error,self.effects_uncertain) } }
impl std::error::Error for Failure {}
pub(crate) async fn exchange<Q: Serialize + Validate, R: DeserializeOwned + Validate>(path:&str, request:&Q, limit:usize, seconds:u64, writes:bool)->Result<R,Failure> {
    let mut uncertain=false;
    let work=async {
        let mut bytes=protocol::codec::encode(request,host::MAX_REQUEST).map_err(native)?;
        bytes.push(b'\n');
        let mut socket=tokio::net::UnixStream::connect(path).await?;
        uncertain=writes;
        socket.write_all(&bytes).await?;
        let mut bytes=Vec::new();
        socket.take((limit+2) as u64).read_to_end(&mut bytes).await?;
        if bytes.last()!=Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n') { return Err(io::Error::other("invalid service reply framing")); }
        protocol::codec::decode_detailed(&bytes,limit+1).map_err(native)
    };
    match tokio::time::timeout(Duration::from_secs(seconds),work).await {
        Ok(Ok(value))=>Ok(value),
        Ok(Err(error))=>Err(Failure{report_id:None,error,effects_uncertain:uncertain}),
        Err(error)=>Err(Failure{report_id:None,error:native(error),effects_uncertain:uncertain}),
    }
}
pub async fn call(config:&ClientConfig, command:Command)->Result<Reply,Failure> {
    config.validate().and_then(|_|command.validate()).map_err(|e|Failure{report_id:None,error:native(e),effects_uncertain:false})?;
    let writes=command.is_write();
    let request=Request{protocol:Protocol::Cron,version:VERSION,request_id:fresh(),command};
    let response:Response=exchange(&config.socket_path,&request,MAX_RESPONSE,config.timeout_seconds,writes).await?;
    if response.request_id!=request.request_id || !receipt_matches(&request.command,&response.reply) {
        return Err(Failure{report_id:None,error:io::Error::other("cron receipt mismatch"),effects_uncertain:writes});
    }
    Ok(response.reply)
}
pub(crate) fn receipt_matches(command:&Command,reply:&Reply)->bool {
    match (command,reply) {
        (_,Reply::Error{..})=>true,
        (Command::Add(spec),Reply::Entry{entry})=>serde_json::to_value(spec).ok()==serde_json::to_value(&entry.spec).ok(),
        (Command::Update{id,spec},Reply::Entry{entry})=>*id==entry.id && serde_json::to_value(spec).ok()==serde_json::to_value(&entry.spec).ok(),
        (Command::Read{id},Reply::Entry{entry})=>*id==entry.id,
        (Command::List{queue_id,after_id},Reply::Entries{entries,..})=>{
            let mut previous=after_id.map(|id|id.to_string());
            for entry in entries {
                let id=entry.id.to_string();
                if queue_id.as_ref().is_some_and(|q|&entry.spec.queue_id!=q) || previous.as_ref().is_some_and(|p|p>=&id){return false;}
                previous=Some(id);
            } true
        },
        (Command::Delete{id,..},Reply::Deleted{id:got})|(Command::Start{id,..},Reply::Triggered{id:got,..})=>id==got,
        _=>false,
    }
}
pub(crate) async fn host_call(path:&str, trace:protocol::TraceId, command:host::Command, seconds:u64, writes:bool)->Result<host::Reply,Failure> {
    let request=host::Request{request_id:fresh(),protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:trace,command};
    let operation=match &request.command {
        host::Command::QueueData{command:mrc_wire_host::queue::SubmissionCommand::QueueContainsOrigin{..}}=>"queue_contains_origin",
        host::Command::QueueAppend{..}=>"queue_append",
        _=>unreachable!("Cron only queries origin or enqueues"),
    };
    let mut dependency_code=None;
    let result=async {
        let response:host::Response=exchange(path,&request,host::MAX_RESPONSE,seconds,writes).await?;
        if response.request_id!=request.request_id || response.trace_id!=trace { return Err(Failure{report_id:None,error:io::Error::other("Host correlation mismatch"),effects_uncertain:writes}); }
        if let host::Reply::Error{code,uncertain}=&response.reply {
            dependency_code=Some(code.clone());
            return Err(Failure{report_id:response.report_id,error:io::Error::other(format!("Host rejected request: {code}")),effects_uncertain:*uncertain});
        }
        if let host::Command::QueueData{command}=&request.command {
            let host::Reply::QueueData{result}=&response.reply else{return Err(Failure{report_id:None,error:io::Error::other("Queue receipt mismatch"),effects_uncertain:writes});};
            command.validate_result(result).map_err(|e|Failure{report_id:None,error:native(e),effects_uncertain:writes})?;
        }
        Ok(response.reply)
    }.await;
    result.map_err(|mut failure:Failure|{
        let context=mrc_reporting::Reporter::new("mrc-crond",env!("CARGO_PKG_VERSION")).context(Some(trace),Some(request.request_id.to_string()),Some(operation.into()));
        let mut facts=mrc_reporting::native_facts(&failure.error);
        facts.insert("host_socket_path".into(),path.into());
        if let Some(code)=dependency_code{facts.insert("dependency_code".into(),code.as_str().into());}
        facts.insert("effects_uncertain".into(),failure.effects_uncertain.into());
        let report=(||{
            let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"dependency_rpc_failed","Cron Host exchange failed",facts)?;
            header.causes=failure.report_id.take().map(|id|vec![id]);
            context.emit(header)
        })();
        failure.report_id=report.ok().map(|writer|writer.id().to_string());
        failure
    })
}
