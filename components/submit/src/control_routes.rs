//! Resolve mailbox consumer reachability before the process handoff to Run.
//! The mailbox service, not this one-shot composer, owns SSH export lifetime.
#[cfg(test)] mod tests;
use crate::adapter::Failure;
use protocol::{TraceId, interfaces::mailbox, interfaces::invocation::Endpoint};
use tokio::{io::{AsyncBufReadExt,AsyncReadExt,AsyncWriteExt,BufReader},net::UnixStream};
use tokio_util::sync::CancellationToken;

pub async fn prepare(mut control:Option<mailbox::Binding>,endpoint:&Endpoint,trace:TraceId,cancel:&CancellationToken)->Result<Option<mailbox::Binding>,Failure> {
    let Some(selected)=&mut control else{return Ok(None);};
    if selected.invocation_id!=trace {return Err(Failure::invalid("mailbox_provisioning","mailbox.invocation_id","Mailbox target must match the prepared execution"));}
    let Some(connection)=&endpoint.ssh else{return Ok(control);};
    if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}
    let id=mrc_reporting::fresh_id().parse().expect("UUID");
    let request=mailbox::Request{request_id:id,protocol:mailbox::Protocol::MrcMailbox,version:mailbox::VERSION,trace_id:trace,
        command:mailbox::Command::Route{mailbox_id:selected.mailbox_id,instance_id:trace,connection:connection.clone()}};
    let mut bytes=protocol::codec::encode(&request,mailbox::MAX_FRAME).map_err(|error|Failure::new("dependency_error").native(&error))?;
    bytes.push(b'\n');
    let operation=async {
        let mut socket=UnixStream::connect(&selected.socket_path).await.map_err(|error|Failure::new("dependency_error").native(&error))?;
        socket.write_all(&bytes).await.map_err(|error|Failure::uncertain("dependency_error").native(&error))?;
        let mut bytes=Vec::new();
        BufReader::new(socket).take(mailbox::MAX_FRAME as u64+1).read_until(b'\n',&mut bytes).await.map_err(|error|Failure::uncertain("dependency_error").native(&error))?;
        if bytes.last()!=Some(&b'\n'){return Err(Failure::uncertain("dependency_error"));}
        let response:mailbox::Response=protocol::codec::decode(&bytes,mailbox::MAX_FRAME).map_err(|error|Failure::uncertain("dependency_error").native(&error))?;
        if response.request_id!=id||response.trace_id!=trace{return Err(Failure::uncertain("dependency_error"));}
        match response.reply {
            mailbox::Reply::Routed{mailbox_id,instance_id,socket_path} if instance_id==trace&&mailbox_id==selected.mailbox_id=>{
                // Wire decoding already validates the consumer socket path.
                Ok(socket_path)
            },
            mailbox::Reply::Error{code,uncertain}=>{
                let mut failure=if uncertain{Failure::uncertain("dependency_error")}else{Failure::new("dependency_error")};
                failure.causes=response.report_id.into_iter().collect();
                failure.details=Some(serde_json::json!({"stage":"mailbox_provisioning","mailbox_code":code}));Err(failure)
            },
            _=>Err(Failure::uncertain("dependency_error")),
        }
    };
    let path=tokio::select!{
        _=cancel.cancelled()=>Err(Failure::uncertain("cancelled")),
        result=tokio::time::timeout(std::time::Duration::from_secs(60),operation)=>result.unwrap_or_else(|error|Err(Failure::uncertain("dependency_error").native(&error))),
    }.map_err(|mut failure|{
        failure.facts.insert("phase".into(),"mailbox_provisioning".into());
        failure.facts.insert("socket_path".into(),selected.socket_path.clone().into());
        failure.facts.insert("invocation_id".into(),trace.to_string().into());
        failure.facts.insert("request_id".into(),id.to_string().into());
        failure.facts.insert("operation".into(),"route_controls".into());
        failure
    })?;
    selected.socket_path=path;
    Ok(control)
}
