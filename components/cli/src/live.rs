//! Generic live delivery through a runtime's exact activity binding. No Run
//! operation names or command allowlist belong here. Aliases construct payloads
//! from the owner's public contract before calling this adapter.
use crate::{client, failure::Failure};
use protocol::TraceId;
use mrc_wire_host::host::{Command, Reply};
use serde_json::Value;
use std::path::Path;
#[path="live_outcomes.rs"] mod outcomes;

/// One submission, no automatic retry. Acceptance is not consumption/application.
pub async fn submit(path: &Path, mailbox_id:protocol::interfaces::mailbox::Reference, instance: TraceId, submission: TraceId, interface:String, version:u32, command: Value) -> Result<(), Failure> {
    match client::control(path, client::trace(), Command::MailboxSubmit {
        mailbox_id,invocation_id: instance, submission_id: submission, interface, version, command,
    }).await? {
        Reply::Accepted {} => Ok(()),
        _ => Err(Failure::new("session_failed", true)),
    }
}

/// Runtime-provided exact binding. Description comes from the consumer that is
/// actually attached, not the executable configured for a later interaction.
pub struct Commands {
    component:String,
    instance:TraceId,
    mailbox_id:protocol::interfaces::mailbox::Reference,
    description:protocol::interfaces::mailbox::LiveDescription,
    delivery:Delivery,
}
#[derive(Clone)]
pub enum Delivery { Host(std::path::PathBuf), HostSet{socket:std::path::PathBuf,set_id:protocol::interfaces::mailbox::Reference}, Mailbox(std::path::PathBuf) }
impl Commands {
    pub fn bound(component:String, instance:TraceId, mailbox_id:protocol::interfaces::mailbox::Reference, description:protocol::interfaces::mailbox::LiveDescription,
        delivery:Delivery)->Result<Self,Failure>{
        use protocol::validation::Validate;
        description.validate().map_err(|e|Failure::new("input_invalid",false).native_error(&e))?;
        if description.component!=component{return Err(Failure::new("input_invalid",false).context("location","live owner identity"));}
        for command in description.commands().map_err(|_|Failure::new("input_invalid",false))? {
            jsonschema::validator_for(&command.request_schema()).map_err(|_|Failure::new("input_invalid",false))?;
            if description.response_bound(command.operation).map_err(|_|Failure::new("input_invalid",false))?.is_some(){
                let schema=description.response_schema(command.operation).map_err(|_|Failure::new("input_invalid",false))?.expect("validated result schema");
                jsonschema::validator_for(&schema).map_err(|_|Failure::new("input_invalid",false))?;
            }
        }
        Ok(Self{component,instance,mailbox_id,description,delivery})
    }
    pub async fn discover_host(path:&Path, instance:TraceId)->Result<Self,Failure>{
        match client::control(path,client::trace(),Command::MailboxDescribe{invocation_id:instance}).await?{
            Reply::MailboxDescription{mailbox_id,invocation_id,component,closed:false,description:Some(description)} if invocation_id==instance=>
                Self::bound(component,instance,mailbox_id,description,Delivery::Host(path.into())),
            _=>Err(Failure::new("session_failed",false)),
        }
    }
    pub fn component(&self)->&str{&self.component}
    pub fn instance_id(&self)->TraceId{self.instance}
    pub fn description(&self)->&protocol::interfaces::mailbox::LiveDescription{&self.description}
    pub fn commands(&self)->Vec<protocol::commands::Command<'_>>{self.description.commands().expect("validated description")}
    /// Retain receipts/outcomes for callers that manage observation/release themselves.
    pub async fn call(&self,operation:&str,input:Value,submission:TraceId)->Result<Value,Failure>{
        self.call_inner(operation,input,submission,false).await
    }
    /// One-shot requester: release a validated owner outcome, or relinquish future
    /// receipt-only observation after acceptance. Pending delivery is not removed.
    /// Unobserved or invalid owner replies remain available for inspection.
    pub async fn call_consuming(&self,operation:&str,input:Value,submission:TraceId)->Result<Value,Failure>{
        self.call_inner(operation,input,submission,true).await
    }
    /// Follow the same submission until its owner replies or its mailbox closes.
    pub async fn query(&self, operation:&str, input:Value) -> Result<Value,Failure> {
        if self.description.response_bound(operation).ok().flatten().is_none() {
            return Err(Failure::new("not_found",false).context("operation",operation));
        }
        let submission = client::trace();
        self.send(operation,input,submission).await?;
        loop {
            let observation = self.observe(operation,submission,1000).await?;
            if observation.outcome.is_some() {
                return self.finish_observation(operation,submission,true,observation).await;
            }
            if observation.closed {
                return Err(Failure::new("not_found",false)
                    .context("live_correlation",self.correlation(operation,submission)));
            }
        }
    }

    async fn send(&self,operation:&str,input:Value,submission:TraceId)->Result<(),Failure>{
        let payload=payload(operation,&input)?;
        match &self.delivery{
            Delivery::Host(path)=>submit(path,self.mailbox_id,self.instance,submission,self.description.interface.clone(),self.description.version,payload).await,
            Delivery::HostSet{socket,set_id}=>match client::control(socket,client::trace(),Command::LiveSubmit{mailbox_id:self.mailbox_id,set_id:*set_id,instance_id:self.instance,submission_id:submission,interface:self.description.interface.clone(),version:self.description.version,command:payload}).await{
                Ok(Reply::Accepted{})=>Ok(()),Ok(_)=>Err(Failure::new("session_failed",true)),Err(e)=>Err(e),
            },
            Delivery::Mailbox(path)=>mailbox_submit(path,self.mailbox_id,self.instance,submission,self.description.interface.clone(),self.description.version,payload).await,
        }.map_err(|e|e.context("live_correlation",self.correlation(operation,submission)))
    }
    async fn call_inner(&self,operation:&str,input:Value,submission:TraceId,release:bool)->Result<Value,Failure>{
        self.send(operation,input,submission).await?;
        let response=self.description.response_bound(operation).map_err(|error|Failure::new("dependency_error",true)
            .native_error(&error).context("live_correlation",self.correlation(operation,submission))
            .context("delivery","accepted").context("receipt_retention","retained"))?;
        if response.is_some(){return self.outcome(operation,submission,release).await;}
        if release {
            self.release_submission(operation,submission).await.map_err(|e|e
                .context("live_correlation",self.correlation(operation,submission))
                .context("delivery","accepted").context("submission_release","unconfirmed"))?;
        }
        Ok(serde_json::json!({"instance_id":self.instance,"submission_id":submission,"correlation":self.correlation(operation,submission),"delivery":"accepted",
            "consumption":"unobserved","application":"unobserved","terminal_result":"not_promised",
            "receipt_retention":if release{"released"}else{"retained"}}))
    }
}
/// Standalone runtimes use the same owner protocol, without any Host service.
async fn mailbox_submit(path:&Path,mailbox_id:protocol::interfaces::mailbox::Reference,instance:TraceId,submission:TraceId,interface:String,version:u32,command:Value)->Result<(),Failure>{
    use protocol::interfaces::mailbox as m;
    match mailbox_exchange(path,m::Command::Submit{mailbox_id,instance_id:instance,submission_id:submission,interface,version,command},true).await?{
        m::Reply::Accepted=>Ok(()),_=>Err(Failure::new("control_transport_failed",true)),
    }
}
pub(crate) async fn mailbox_exchange(path:&Path,command:protocol::interfaces::mailbox::Command,mutating:bool)->Result<protocol::interfaces::mailbox::Reply,Failure>{
    use tokio::{net::UnixStream,io::{AsyncWriteExt,AsyncBufReadExt,AsyncReadExt,BufReader}};
    use protocol::interfaces::mailbox as m;
    let request=m::Request{protocol:m::Protocol::MrcMailbox,version:m::VERSION,request_id:client::trace(),
        trace_id:client::trace(),command};
    let mut bytes=protocol::codec::encode(&request,m::MAX_FRAME).map_err(|_|Failure::new("input_invalid",false))?;bytes.push(b'\n');
    let mut sent=false;
    let exchange=async {
        let mut socket=UnixStream::connect(path).await.map_err(|e|Failure::new("control_transport_failed",false).native_error(&e))?;
        sent=true;
        socket.write_all(&bytes).await.map_err(|e|Failure::new("control_transport_failed",mutating).native_error(&e))?;
        let mut bytes=vec![];
        BufReader::new(socket).take(m::MAX_FRAME as u64+1).read_until(b'\n',&mut bytes).await
            .map_err(|e|Failure::new("control_transport_failed",mutating).native_error(&e))?;
        if bytes.last()!=Some(&b'\n'){return Err(Failure::new("control_transport_failed",mutating));}
        let response:m::Response=protocol::codec::decode(&bytes,m::MAX_FRAME).map_err(|_|Failure::new("control_transport_failed",mutating))?;
        if response.request_id!=request.request_id||response.trace_id!=request.trace_id{return Err(Failure::new("control_transport_failed",mutating));}
        match response.reply{m::Reply::Error{code,uncertain}=>{
            let mut failure=Failure::new(code.as_str(),uncertain)
                .context("mailbox_exchange",serde_json::json!({"request_id":request.request_id,"trace_id":request.trace_id}));
            failure.causes.extend(response.report_id);
            Err(failure)
        },reply=>Ok(reply)}
    };
    match tokio::time::timeout(std::time::Duration::from_secs(5),exchange).await{
        Ok(result)=>result,Err(_)=>Err(Failure::new("control_transport_failed",sent&&mutating)),
    }
}

pub(crate) fn payload(operation:&str,input:&Value)->Result<Value,Failure>{
        let mut payload=input.clone();
        let object=payload.as_object_mut().ok_or_else(||Failure::new("input_invalid",false))?;
        if object.contains_key("type"){return Err(Failure::new("input_invalid",false));}
        object.insert("type".into(),operation.into());
        if serde_json::to_vec(&payload).expect("payload").len()>protocol::interfaces::mailbox::MAX_BYTES{return Err(Failure::new("request_limit",false));}
        Ok(payload)
    }

pub(crate) fn validate_result(description:&protocol::interfaces::mailbox::LiveDescription,operation:&str,value:&Value)->Result<(),Failure>{
    let schema=description.response_schema(operation).map_err(|e|Failure::new("dependency_error",true).native_error(&e))?.ok_or_else(||Failure::new("dependency_error",true))?;
    jsonschema::validator_for(&schema).map_err(|_|Failure::new("dependency_error",true))?.validate(value)
        .map_err(|e|Failure::new("dependency_error",true).context("location",e.instance_path.to_string()))?;
    if serde_json::to_vec(value).expect("owner value").len()>description.response_bound(operation).expect("validated bound").expect("owner reply") {
        return Err(Failure::new("response_limit",true));
    }
    Ok(())
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    #[tokio::test]
    async fn mailbox_cause_requires_valid_response_correlation() {
        use protocol::interfaces::mailbox as m;
        use tokio::io::{AsyncBufReadExt,AsyncWriteExt,BufReader};
        for correlated in [true,false] {
            let directory=tempfile::tempdir().unwrap();let path=directory.path().join("mailbox.sock");
            let listener=tokio::net::UnixListener::bind(&path).unwrap();let cause=client::trace().to_string();let server_cause=cause.clone();
            let server=tokio::spawn(async move {
                let (socket,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(socket);let mut bytes=vec![];reader.read_until(b'\n',&mut bytes).await.unwrap();
                let request:m::Request=protocol::codec::decode(&bytes,m::MAX_FRAME).unwrap();
                let response=m::Response{protocol:m::Protocol::MrcMailbox,version:m::VERSION,request_id:if correlated{request.request_id}else{client::trace()},trace_id:request.trace_id,report_id:Some(server_cause),reply:m::Reply::Error{code:"conflict".parse().unwrap(),uncertain:false}};
                let mut bytes=protocol::codec::encode(&response,m::MAX_FRAME).unwrap();bytes.push(b'\n');reader.get_mut().write_all(&bytes).await.unwrap();
                (request.request_id,request.trace_id)
            });
            let failure=mailbox_exchange(&path,m::Command::Ping,true).await.unwrap_err();let (request,trace)=server.await.unwrap();
            if correlated {assert_eq!(failure.causes,vec![cause]);assert!(!failure.uncertain);assert_eq!(failure.facts["mailbox_exchange"],serde_json::json!({"request_id":request,"trace_id":trace}));}
            else {assert!(failure.causes.is_empty());assert!(failure.uncertain);}
        }
    }
}
