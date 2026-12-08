//! Entry owns the required exchange; common Reporting owns stderr delivery.
use nix::libc as c;
use serde_json::{Value,json};
use protocol::message::{ErrorCode,ErrorOutcome,Settlement};
use std::{io,time::{Duration,Instant}};
pub struct Records {
    pub observation_only:bool,
    pub trace_id:Option<protocol::TraceId>,pub request_id:Option<String>,pub instance_id:String,
    publisher:Option<crate::publication::Publisher>,pub result_delivery:protocol::output::ResultDelivery,
    pub causes:Vec<String>,pub dependencies:Vec<protocol::report::ObservationRef>,delivery_failed:bool,
}
impl Records {
    pub fn new()->Self{Self{observation_only:false,trace_id:None,request_id:None,instance_id:mrc_reporting::instance_id().into(),publisher:None,result_delivery:Default::default(),causes:Vec::new(),dependencies:Vec::new(),delivery_failed:false}}
    pub fn select(&mut self,targets:&[protocol::output::Target],delivery:protocol::output::ResultDelivery) {
        self.result_delivery=delivery;
        if let Some(trace)=self.trace_id {self.publisher=Some(crate::publication::Publisher::new(targets,trace,"mrc-run",&self.instance_id));}
    }
    pub fn publish(&self,kind:protocol::output::Kind,value:&impl serde::Serialize){if let Some(p)=&self.publisher{p.emit(kind,value);}}
    pub fn deliver_product(&self,bytes:&[u8])->io::Result<()>{
        if let Ok(value)=serde_json::from_slice::<Value>(bytes){self.publish(protocol::output::Kind::Result,&value);}
        if self.result_delivery==protocol::output::ResultDelivery::Stdout{deliver(1,bytes)}else{Ok(())}
    }
    pub fn references(&mut self,result:&Value) {
        self.causes=result.get("causes").and_then(|v|serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        self.dependencies=result.get("dependencies").and_then(|v|serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    }
    pub fn warning(&mut self,code:ErrorCode)->io::Result<()> {
        let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(self.trace_id,self.request_id.clone(),None);
        let header=context.header(protocol::report::Level::Warning,protocol::report::Disposition::Observation,code.as_str(),"Requested optional output fields were unavailable",Default::default())?;
        let report=context.emit(header)?;self.publish(protocol::output::Kind::Warning,&mrc_reporting::projection(report.header()));Ok(())
    }
    pub fn error(&mut self,code:ErrorCode,message:&str,outcome:ErrorOutcome,uncertain:bool,details:Option<Value>)->io::Result<()>{
        if self.delivery_failed{return Err(io::Error::other("report delivery already failed"));}
        let facts=match details {None=>Default::default(),Some(Value::Object(facts))=>facts,Some(_)=>return Err(io::Error::new(io::ErrorKind::InvalidInput,"owner facts must be an object"))};
        let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(self.trace_id,self.request_id.clone(),None);
        let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,code.as_str(),message,facts)?;
        if self.observation_only {header.disposition=protocol::report::Disposition::Observation;}else{header.outcome=Some(outcome);header.settlement=uncertain.then_some(Settlement::Uncertain);}
        if !self.causes.is_empty(){header.causes=Some(self.causes.clone());}
        if !self.dependencies.is_empty(){header.dependencies=Some(self.dependencies.clone());}
        match context.emit(header){
            Ok(report)=>{self.publish(protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));self.causes=vec![report.id().into()];Ok(())},
            Err(e)=>{self.delivery_failed=true;Err(e)},
        }
    }
}
pub fn deliver(fd: i32, bytes: &[u8]) -> io::Result<()> {
    let flags=unsafe { c::fcntl(fd,c::F_GETFL) };
    if flags<0 || unsafe { c::fcntl(fd,c::F_SETFL,flags|c::O_NONBLOCK) }<0 { return Err(io::Error::last_os_error()); }
    let result=(|| {
        let deadline=Instant::now()+Duration::from_secs(5);
        let mut offset=0;
        while offset<bytes.len() {
            if Instant::now()>=deadline { return Err(io::Error::other("delivery timeout")); }
            let n=unsafe { c::write(fd,bytes[offset..].as_ptr().cast(),bytes.len()-offset) };
            if n>0 { offset+=n as usize; continue; }
            if n==0 { return Err(io::Error::other("zero write")); }
            let e=io::Error::last_os_error();
            if !matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted) { return Err(e); }
            let mut poll=c::pollfd { fd,events:c::POLLOUT,revents:0 };
            unsafe { c::poll(&mut poll,1,20); }
        }
        Ok(())
    })();
    if unsafe { c::fcntl(fd,c::F_SETFL,flags) }<0 { return Err(io::Error::last_os_error()); }
    result
}
/// Run-owned projection of the public message contract and resource budgets.
pub fn execution_contract() -> protocol::execution::ExecutionContract {
    use protocol::execution::*;
    ExecutionContract {
        requests_per_process:1,
        exits:Exits {success:0,production_failure:1,input_rejection:2,delivery_failure:3},
        messages:protocol::execution::ReportStream::new(),
        observations:Some(protocol::execution::Records {schema:protocol::schemas::observation(),max_record_bytes:65536,max_records:20102,max_total_bytes:16*1024*1024}),
        budgets:Budgets {required_delivery_ms:5000,cleanup_ms:Some(3000),optional_connect_ms:0,optional_write_ms:200,optional_buffer_bytes:35651584+65536,
            lifecycle:json!({"cancellation":"Stop effects; TERM owned unreaped child, KILL after 2s, bound reap/drain to 1s; interrupted dependency effects remain uncertain", "limits":"Input 16MiB; dependency streams 32MiB each; product 33554431 bytes; configured turn/tool/time limits", "partial":"Only actual validated products and exchange facts; no manufactured continuation; interaction_items excludes supplied history"})},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_records_are_rejected_before_delivery() {
        let mut records = Records::new();
        assert!(records.error(ErrorCode::Cancelled, "Run cancelled", ErrorOutcome::Cancelled, true, None).is_err());
        assert!(records.error(ErrorCode::InputInvalid, "Invalid Run request", ErrorOutcome::Rejected, false, Some(json!("private content"))).is_err());
    }
}
