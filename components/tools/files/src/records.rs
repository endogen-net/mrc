//! Entry owns the required exchange; common Reporting owns stderr delivery.
use libc as c;
use serde_json::{Value,json};
use protocol::message::{ErrorCode,ErrorOutcome,Settlement};
use std::{io,time::{Duration,Instant}};
pub struct Records {
    pub reporting:Option<mrc_reporting::Context>,
    pub trace_id:Option<protocol::TraceId>,pub request_id:Option<String>,pub instance_id:String,
    publisher:Option<crate::publication::Publisher>,pub result_delivery:protocol::output::ResultDelivery,
    pub causes:Vec<String>,pub dependencies:Vec<protocol::report::ObservationRef>,delivery_failed:bool,
}
impl Records {
    pub fn new()->Self{Self{reporting:None,trace_id:None,request_id:None,instance_id:mrc_reporting::instance_id().into(),publisher:None,result_delivery:Default::default(),causes:Vec::new(),dependencies:Vec::new(),delivery_failed:false}}
    pub fn select(&mut self,targets:&[protocol::output::Target],delivery:protocol::output::ResultDelivery) {
        self.result_delivery=delivery;
        if let Some(trace)=self.trace_id {self.publisher=Some(crate::publication::Publisher::new(targets,trace,"mrc-tool-files",&self.instance_id));}
    }
    pub fn publish(&self,kind:protocol::output::Kind,value:&impl serde::Serialize){if let Some(p)=&self.publisher{p.emit(kind,value);}}
    pub fn deliver_product(&self,bytes:&[u8])->io::Result<()>{
        if let Ok(value)=serde_json::from_slice::<Value>(bytes){self.publish(protocol::output::Kind::Result,&value);}
        if self.result_delivery==protocol::output::ResultDelivery::Stdout{deliver(1,bytes)}else{Ok(())}
    }
    pub fn context(&self)->mrc_reporting::Context {if let Some(context)=&self.reporting{return context.clone();}mrc_reporting::Reporter::new("mrc-tool-files",env!("CARGO_PKG_VERSION")).context(self.trace_id,self.request_id.clone(),None)}
    pub fn error_observation(&self,error:&crate::error::Error)->io::Result<String> {
        self.observation(error,protocol::report::Level::Error,protocol::output::Kind::Error)
    }
    /// Called only after the operation owner has classified a handled rejection.
    /// Keep the failed tool result and native evidence; this is not a terminal failure.
    pub fn operation_observation(&self,error:&crate::error::Error)->io::Result<String> {
        self.observation(error,protocol::report::Level::Warning,protocol::output::Kind::Warning)
    }
    fn observation(&self,error:&crate::error::Error,level:protocol::report::Level,kind:protocol::output::Kind)->io::Result<String> {
        let mut causes=Vec::new();for previous in &error.prior{causes.push(self.error_observation(previous)?);}
        let context=self.context();let mut header=context.header(level,protocol::report::Disposition::Observation,error.code.as_str(),"File operation could not complete",error.evidence())?;
        if !causes.is_empty(){header.causes=Some(causes);}
        let report=context.emit(header)?;self.publish(kind,&mrc_reporting::projection(report.header()));Ok(report.id().into())
    }
    pub fn error(&mut self,code:ErrorCode,outcome:ErrorOutcome,uncertain:bool,details:Option<Value>)->io::Result<()>{
        if self.delivery_failed{return Err(io::Error::other("report delivery already failed"));}
        let facts=match details {None=>Default::default(),Some(Value::Object(facts))=>facts,Some(_)=>return Err(io::Error::new(io::ErrorKind::InvalidInput,"owner facts must be an object"))};
        let context=self.context();
        let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,code.as_str(),"The requested operation did not complete",facts)?;
        header.outcome=Some(outcome);header.settlement=uncertain.then_some(Settlement::Uncertain);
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
pub fn metadata() -> Value {
    json!({"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
        "messages":protocol::execution::ReportStream::new(),
        "observations":{"schema":protocol::schemas::observation(),"max_record_bytes":4096,"max_records":3,"max_total_bytes":12291},
        "budgets":{"required_delivery_ms":5000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584+65536,
        "lifecycle":{"cancellation":"Stop between bounded filesystem steps; remove owned stages; report published effects.",
        "cleanup":"At most 16 owned stage removals and parent fsyncs; filesystem calls are OS-bound, including cleanup.",
        "partial_output":"Success requires exit 0 and a delivered complete product; lost output does not mean no effects.",
        "concurrency":"Optimistic identity/hash checks; atomic per-file publication, no external-writer CAS or multi-file transaction.",
        "optional_sockets":"Explicitly propagated targets; bounded direct publication, reconnect for later records, no replay."}}})
}
