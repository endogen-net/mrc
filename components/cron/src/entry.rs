//! Client executable boundary: human commands, direct Gate target, and model adapter.
use mrc_wire_automation::cron::*;
use protocol::validation::Validate;
use std::{io,os::fd::AsRawFd,time::{Duration,Instant}};
use serde_json::{Value,json};
fn metadata()->Value {
    json!({"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
        "messages":protocol::execution::ReportStream::new(),
        "budgets":{"required_delivery_ms":5000,"cleanup_ms":6000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584+65536,
        "lifecycle":{"cancellation":"No enqueue replay. Tool adapter settles its owned helper; remote effects may remain.","delivery":"Bounded pipes and sockets; filesystem calls remain OS-bound."}}})
}
pub fn describe()->io::Result<()> {
    let mut request=protocol::schemas::generated::<protocol::tools::Request>();
    request["properties"]["operation"]=json!({"enum":["cron_manage","describe_tools"]});
    request["properties"]["input"]=json!({"oneOf":[protocol::schemas::generated::<Command>(),protocol::schemas::generated::<Empty>()]});
    let config=json!({"oneOf":[protocol::schemas::generated::<ToolConfig>(),protocol::schemas::generated::<ClientConfig>(),protocol::schemas::generated::<Empty>()]});
    request["properties"]["config"]=config.clone();
    let value=json!({"discovery_version":2,"component":{"role":"tool","id":"cron","executable":"mrc-cron","version":env!("CARGO_PKG_VERSION"),"description":"Manage daemon-owned interval/manual entries. Model calls use Execute and Gate."},
        "contracts":[{"id":"cron","version":1,"invocation":["invoke"],"transport":"json-lines","max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,
        "request":request,"configuration":config,"configuration_location":"config","response":protocol::schemas::generated::<protocol::component::Product<Value>>(),"execution":metadata()}]});
    deliver_json(&value)
}
fn report(request:Option<&protocol::tools::Request>,error:&(dyn std::error::Error+'static),outcome:protocol::message::ErrorOutcome,uncertain:bool,cause:Option<&str>)->i32 {
    let context=mrc_reporting::Reporter::new("mrc-cron",env!("CARGO_PKG_VERSION")).context(request.map(|r|r.trace_id),request.and_then(|r|r.request_id.clone()),request.map(|r|r.operation.clone()));
    let result=(||{
        let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,"cron_operation_failed","Cron client operation did not complete",mrc_reporting::native_facts(error))?;
        header.outcome=Some(outcome);header.settlement=uncertain.then_some(protocol::message::Settlement::Uncertain);
        if let Some(id)=cause{header.causes=Some(vec![id.into()]);}
        let record=context.emit(header)?;
        if let Some(request)=request{
            let publisher=mrc_output::Publisher::new(&request.output_targets,request.trace_id,"mrc-cron",mrc_reporting::instance_id());
            publisher.emit(protocol::output::Kind::Error,&mrc_reporting::projection(record.header()));
        }
        Ok::<_,io::Error>(())
    })();
    if result.is_err()||mrc_reporting::delivery_failed()||outcome==protocol::message::ErrorOutcome::DeliveryFailed{3}else if outcome==protocol::message::ErrorOutcome::Rejected{2}else{1}
}
/// Pipe delivery is bounded, unlike a blocking stdout write to an absent consumer.
pub fn deliver_json(value:&Value)->io::Result<()> {
    let mut bytes=serde_json::to_vec(value)?;bytes.push(b'\n');
    let fd=io::stdout().as_raw_fd();let flags=unsafe{libc::fcntl(fd,libc::F_GETFL)};
    if flags<0||unsafe{libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK)}<0{return Err(io::Error::last_os_error());}
    let result=(||{
        let end=Instant::now()+Duration::from_secs(5);let mut sent=0;
        while sent<bytes.len(){
            if Instant::now()>=end{return Err(io::Error::new(io::ErrorKind::TimedOut,"cron output deadline expired"));}
            let n=unsafe{libc::write(fd,bytes[sent..].as_ptr().cast(),bytes.len()-sent)};
            if n>0{sent+=n as usize;continue;}if n==0{return Err(io::Error::new(io::ErrorKind::WriteZero,"zero output write"));}
            let error=io::Error::last_os_error();if !matches!(error.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted){return Err(error);}
            let mut poll=libc::pollfd{fd,events:libc::POLLOUT,revents:0};if unsafe{libc::poll(&mut poll,1,20)}<0 && io::Error::last_os_error().kind()!=io::ErrorKind::Interrupted{return Err(io::Error::last_os_error());}
        }Ok(())
    })();
    if unsafe{libc::fcntl(fd,libc::F_SETFL,flags)}<0{return Err(io::Error::last_os_error());}result
}
fn frame()->io::Result<Vec<u8>> {
    let end=Instant::now()+Duration::from_secs(5);let mut bytes=Vec::new();
    loop {
        if Instant::now()>=end{return Err(io::Error::new(io::ErrorKind::TimedOut,"cron input deadline expired"));}
        let mut poll=libc::pollfd{fd:0,events:libc::POLLIN,revents:0};let n=unsafe{libc::poll(&mut poll,1,20)};
        if n<0{let error=io::Error::last_os_error();if error.kind()==io::ErrorKind::Interrupted{continue;}return Err(error);}if n==0{continue;}
        let mut buffer=[0;8192];let n=unsafe{libc::read(0,buffer.as_mut_ptr().cast(),buffer.len())};
        if n<0{let error=io::Error::last_os_error();if error.kind()==io::ErrorKind::Interrupted{continue;}return Err(error);}if n==0{return Err(io::Error::other("EOF before cron request frame"));}
        bytes.extend_from_slice(&buffer[..n as usize]);
        if bytes.len()>MAX_REQUEST+1{return Err(io::Error::other("cron request bound exceeded"));}
        if let Some(end)=bytes.iter().position(|b|*b==b'\n'){
            if end+1!=bytes.len(){return Err(io::Error::other("multiple cron request frames"));}return Ok(bytes);
        }
    }
}
pub fn invoke()->i32 {
    let request=match frame().and_then(|bytes|protocol::codec::decode_detailed::<protocol::tools::Request>(&bytes,MAX_REQUEST+1).map_err(crate::native)){
        Ok(request)=>request,Err(error)=>return report(None,&error,protocol::message::ErrorOutcome::Rejected,false,None),
    };
    let(tool,client,command)=match binding(&request){Ok(v)=>v,Err(error)=>return report(Some(&request),&error,protocol::message::ErrorOutcome::Rejected,false,None)};
    let mut exit=0;
    let result=if let Some(command)=command {
        let runtime=match tokio::runtime::Builder::new_current_thread().enable_all().build(){Ok(r)=>r,Err(error)=>return report(Some(&request),&error,protocol::message::ErrorOutcome::Failed,false,None)};
        let reply=runtime.block_on(dispatch_model(&request,tool,client,command));
        let reply=match reply{Ok(reply)=>reply,Err(failure)=>return report(Some(&request),&failure.error,protocol::message::ErrorOutcome::Failed,failure.effects_uncertain,None)};
        if let Reply::Error{code,effects_uncertain,report_id}=&reply{
            exit=report(Some(&request),&io::Error::other(format!("Cron daemon refused operation: {code}")),protocol::message::ErrorOutcome::Failed,*effects_uncertain,Some(report_id));
        }
        json!(reply)
    }else{
        json!({"tools":descriptions()})
    };
    let mut value=json!({"protocol":"mrc-component","version":1,"trace_id":request.trace_id,"result":result});
    if let Some(id)=&request.request_id{value["request_id"]=Value::String(id.clone());}
    let publisher=mrc_output::Publisher::new(&request.output_targets,request.trace_id,"mrc-cron",mrc_reporting::instance_id());publisher.emit(protocol::output::Kind::Result,&value);
    if request.result_delivery==protocol::output::ResultDelivery::Stdout {
        if let Err(error)=deliver_json(&value){return report(Some(&request),&error,protocol::message::ErrorOutcome::DeliveryFailed,true,None);}
    }
    if mrc_reporting::delivery_failed(){3}else{exit}
}

pub fn descriptions()->Vec<protocol::tools::Description> {
        // Command is a tagged enum of objects. Schemars emits its variants under
        // oneOf; Turn also requires the parameter root to declare object explicitly.
        let mut parameters = protocol::schemas::generated::<Command>();
        parameters["type"] = serde_json::json!("object");
        let tool=protocol::tools::Description{version:1,name:"cron_manage".into(),description:"Manage Queue-targeted interval/manual cron entries: add, update, list, read, delete, start. Start enqueues only; Queue execution controls remain separate. skip_if_queued skips when this entry has outstanding Queue work. Never retry uncertain mutations. Updates replace the full spec and reset its interval; IDs and original model attribution remain stable.".into(),parameters,capture_directory:false,working_directory_config:None,host_session_config:None,runtime_target:Some("cron".into())};
        vec![tool]
}
fn binding(request:&protocol::tools::Request)->io::Result<(Option<ToolConfig>,Option<ClientConfig>,Option<Command>)> {

        if request.operation=="describe_tools"{
            serde_json::from_value::<Empty>(request.input.clone()).map_err(crate::native)?;
            serde_json::from_value::<Empty>(request.config.clone()).map_err(crate::native)?;return Ok((None,None,None));
        }
        if request.operation!="cron_manage"{return Err(io::Error::other("unsupported cron operation"));}
        let command:Command=serde_json::from_value(request.input.clone()).map_err(crate::native)?;command.validate().map_err(crate::native)?;
        if request.config.get("runtime_gate").is_some(){
            let config:ToolConfig=serde_json::from_value(request.config.clone()).map_err(crate::native)?;config.validate().map_err(crate::native)?;Ok((Some(config),None,Some(command)))
        }else{
            let config:ClientConfig=serde_json::from_value(request.config.clone()).map_err(crate::native)?;config.validate().map_err(crate::native)?;Ok((None,Some(config),Some(command)))
        }

}
/// Embedded model control; caller owns reporting and terminal delivery.
pub async fn invoke_model(request:&protocol::tools::Request)->Result<Value,crate::client::Failure> {
    let (tool,client,command)=binding(request).map_err(|error|crate::client::Failure{error,effects_uncertain:false,report_id:None})?;
    match command {
        Some(command)=>dispatch_model(request,tool,client,command).await.map(|reply|json!(reply)),
        None=>Ok(json!({"tools":descriptions()})),
    }
}
async fn dispatch_model(request:&protocol::tools::Request,tool:Option<ToolConfig>,client:Option<ClientConfig>,command:Command)->Result<Reply,crate::client::Failure> {
    if let Some(config)=tool {crate::gate::invoke(request,config,&command).await}
    else {crate::client::call(&client.expect("validated direct binding"),command).await}
}
