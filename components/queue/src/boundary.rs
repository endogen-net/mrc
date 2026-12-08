// This executable's input, product and record delivery boundary.
use serde_json::{Value, json};
use std::{io::{self}, time::{Duration, Instant}};
pub const MAX_PRODUCT_BYTES: usize = mrc_discovery_protocol::interfaces::queue::MAX_RESPONSE;
pub fn read_frame(max: usize) -> io::Result<Result<Vec<u8>, &'static str>> {
    let mut bytes=Vec::new();
    loop {
        if crate::CANCEL.load(std::sync::atomic::Ordering::Relaxed) {return Ok(Err("cancelled"));}
        let mut poll=libc::pollfd{fd:libc::STDIN_FILENO,events:libc::POLLIN,revents:0};
        let ready=unsafe{libc::poll(&mut poll,1,50)};
        if ready<0 {let e=io::Error::last_os_error();if e.kind()==io::ErrorKind::Interrupted{continue;}return Err(e);}
        if ready==0 {continue;}
        let mut chunk=[0u8;8192];let n=unsafe{libc::read(libc::STDIN_FILENO,chunk.as_mut_ptr().cast(),chunk.len())};
        if n<0 {let e=io::Error::last_os_error();if e.kind()==io::ErrorKind::Interrupted{continue;}return Err(e);}
        if n==0 {return Ok(Err("invalid_request"));}
        let chunk=&chunk[..n as usize];let newline=chunk.iter().position(|b|*b==b'\n');let n=newline.unwrap_or(chunk.len());
        if bytes.len()+n>max {return Ok(Err("invalid_request"));}bytes.extend_from_slice(&chunk[..n]);
        if newline.is_some(){return Ok(Ok(bytes));}
    }
}

pub fn correlation(value: &Value) -> Option<&str> {
    value.get("request_id").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len()<=256)
}
fn write_fd(fd: i32, bytes: &[u8]) -> io::Result<()> {
    let flags=unsafe { libc::fcntl(fd,libc::F_GETFL) };
    if flags<0 || unsafe { libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK) }<0 { return Err(io::Error::last_os_error()); }
    let result=(|| {
        let deadline=Instant::now()+Duration::from_secs(1); let mut sent=0;
        while sent<bytes.len() {
            let n=unsafe { libc::write(fd,bytes[sent..].as_ptr().cast(),bytes.len()-sent) };
            if n>0 { sent+=n as usize; continue; }
            if n==0 { return Err(io::Error::other("delivery stopped")); }
            let e=io::Error::last_os_error();
            if !matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted) { return Err(e); }
            if Instant::now()>=deadline { return Err(io::Error::new(io::ErrorKind::TimedOut,"delivery deadline")); }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    })();
    if unsafe { libc::fcntl(fd,libc::F_SETFL,flags) }<0&&result.is_ok(){return Err(io::Error::last_os_error());}
    result
}
pub fn output(value: &Value) -> io::Result<()> {
    let mut bytes=serde_json::to_vec(value)?;
    if bytes.len()>MAX_PRODUCT_BYTES { return Err(io::Error::other("product bound")); }
    bytes.push(b'\n'); write_fd(libc::STDOUT_FILENO,&bytes)
}
pub fn product(result: Value, id: Option<&str>,trace:mrc_discovery_protocol::TraceId) -> Value {
    let mut value=json!({"protocol":"mrc-component","version":1,"trace_id":trace,"result":result});
    if let Some(id)=id { value["request_id"]=json!(id); } value
}
pub fn report(code: &str, outcome: &str, id: Option<&str>, operation: Option<&str>, publisher: Option<&crate::publication::Publisher>, uncertain: bool, details: Option<Value>,trace:Option<mrc_discovery_protocol::TraceId>) -> u8 {
    let mut error=crate::error::Error::new("boundary_failure",message(code));
    if let Some(Value::Object(facts))=details {error.facts=facts;}
    error.uncertain=uncertain;
    emit(&error,code,outcome,id,operation,publisher,trace)
}
pub fn error(error:&crate::error::Error,outcome:&str,id:Option<&str>,operation:Option<&str>,publisher:Option<&crate::publication::Publisher>,trace:Option<mrc_discovery_protocol::TraceId>)->u8 {
    emit(error,error.code,outcome,id,operation,publisher,trace)
}
fn emit(error:&crate::error::Error,code:&str,outcome:&str,id:Option<&str>,operation:Option<&str>,publisher:Option<&crate::publication::Publisher>,trace:Option<mrc_discovery_protocol::TraceId>)->u8 {
    use mrc_discovery_protocol::{message::{ErrorOutcome,Settlement},report::{Level,Disposition}};
    let context=mrc_reporting::Reporter::new("mrc-queue",env!("CARGO_PKG_VERSION")).context(trace,id.map(str::to_owned),operation.map(str::to_owned));
    fn send(context:&mrc_reporting::Context,error:&crate::error::Error,code:&str,outcome:Option<ErrorOutcome>,publisher:Option<&crate::publication::Publisher>)->io::Result<String> {
        let mut causes=Vec::new();
        for prior in &error.prior {causes.push(send(context,prior,prior.code,None,publisher)?);}
        let mut facts=error.facts.clone();
        if let Some(effects)=&error.effects {facts.insert("effects".into(),effects.clone());}
        let mut header=context.header(Level::Error,if outcome.is_some(){Disposition::Terminal}else{Disposition::Observation},code,&error.message,facts)?;
        header.outcome=outcome;
        if outcome.is_some()&&error.uncertain {header.settlement=Some(Settlement::Uncertain);}
        if !causes.is_empty(){header.causes=Some(causes);}
        let report=context.emit(header)?;
        if let Some(publisher)=publisher {publisher.emit(mrc_discovery_protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}
        Ok(report.id().into())
    }
    let outcome=match outcome {"rejected"=>ErrorOutcome::Rejected,"delivery_failed"=>ErrorOutcome::DeliveryFailed,"cancelled"=>ErrorOutcome::Cancelled,"limit"=>ErrorOutcome::Limit,_=>ErrorOutcome::Failed};
    if send(&context,error,code,Some(outcome),publisher).is_err() || outcome==ErrorOutcome::DeliveryFailed {3} else if outcome==ErrorOutcome::Rejected {2} else {1}
}
fn message(code: &str) -> &'static str {
    match code {
        "invalid_request"=>"Request or executable arguments are invalid",
        "input_io_failed"=>"Request could not be read",
        "signal_setup_failed"=>"Cancellation handlers could not be installed",
        "output_delivery_failed"=>"Required output could not be delivered",
        "output_limit"=>"Required product exceeds the declared bound",
        "cancelled"=>"Execution was cancelled and cleanup confirmed",
        "limit"=>"Execution reached a declared limit",
        _=>"Required operation did not complete",
    }
}
pub fn execution() -> mrc_discovery_protocol::execution::ExecutionContract {
    use mrc_discovery_protocol::execution::*;
    ExecutionContract { requests_per_process:1, exits:Exits {success:0,production_failure:1,input_rejection:2,delivery_failure:3},
        messages:mrc_discovery_protocol::execution::ReportStream::new(),
        observations:Some(Records {schema:mrc_discovery_protocol::schemas::component_observations("mrc-queue",json!({"type":"object","properties":{"event":{"enum":["started","completed","failed","result_write_failed"]}},"required":["event"],"additionalProperties":false})),max_record_bytes:2048,max_records:4,max_total_bytes:8196}),
        budgets:Budgets {required_delivery_ms:1000,cleanup_ms:Some(1000),optional_connect_ms:0,optional_write_ms:200,optional_buffer_bytes:35651584+65536,lifecycle:json!({"partial_product":"Queue emits no partial product; failed acknowledgement does not prove rollback","cancellation":"Cancellation is checked while acquiring the per-operation store lock. An admitted atomic operation returns its actual outcome."})}}
}
pub fn text(bytes: &[u8]) -> io::Result<()> { write_fd(libc::STDOUT_FILENO,bytes) }
