//! Flow owns workflow state; Queue owns step packages; Host owns executions.
mod store;
mod client;
mod worker;
mod child;
mod diagnostics;
mod recovery;
pub mod entry;
use mrc_wire_automation::flow::*;
use mrc_discovery_protocol::TraceId;
use serde::{Serialize,Deserialize};
use std::io;
pub(crate) fn native(e:impl std::error::Error+Send+Sync+'static)->io::Error {io::Error::other(e)}
pub(crate) fn fresh()->TraceId {uuid::Uuid::new_v4().to_string().parse().expect("UUID")}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    #[serde(default)] child_failure:Option<ChildFailure>,
    version:u8,id:TraceId,queue_id:String,session_id:String,steps:Vec<Step>,index:usize,phase:Phase,
    launch_pending:bool,paused:bool,blocked:Option<String>,worker:Option<TraceId>,job:Option<Job>,
    last_implementation:Option<TraceId>,preparation:Option<Handoff>,finished:Vec<Finished>,
    report_refs:Vec<String>,
    #[serde(default)] recovered_attempts:Vec<RecoveredAttempt>,
}
#[derive(Clone,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct ChildFailure {trace:TraceId,code:String,uncertain:bool,reports:Vec<String>}
impl Plan {
    fn new(id:TraceId,input:PlanInput)->Self{Self{child_failure:None,version:4,id,queue_id:input.queue_id,session_id:input.session_id,steps:input.steps,index:0,phase:Phase::Prepare,launch_pending:false,paused:true,blocked:None,worker:None,job:None,last_implementation:None,preparation:None,finished:Vec::new(),report_refs:Vec::new(),recovered_attempts:Vec::new()}}
}

impl From<&Plan> for Status {
    fn from(p:&Plan)->Self {Self{id:p.id,queue_id:p.queue_id.clone(),session_id:p.session_id.clone(),steps:p.steps.clone(),index:p.index,phase:p.phase,launch_pending:p.launch_pending,paused:p.paused,blocked:p.blocked.clone(),worker:p.worker,job:p.job.clone(),last_implementation:p.last_implementation,preparation:p.preparation.clone(),finished:p.finished.clone(),report_refs:p.report_refs.clone(),recovered_attempts:p.recovered_attempts.clone(),recovery:recovery::availability(p)}}
}

impl Plan {
    fn validate_storage(&self,id:TraceId)->io::Result<()>{
        if let Some(f)=&self.child_failure{
            if self.job.as_ref().map(|j|j.trace)!=Some(f.trace)||f.reports.len()>16{return Err(io::Error::other("invalid Flow child failure identity"));}
            if f.code.is_empty()||f.code.len()>256{return Err(io::Error::other("invalid Flow child failure code"));}
            for id in &f.reports{mrc_discovery_protocol::report::uuid(id).map_err(native)?;}
        }
        use mrc_discovery_protocol::validation::Validate;
        if self.version!=4||self.id!=id{return Err(io::Error::other("invalid Flow storage identity"));}
        Status::from(self).validate().map_err(native)
    }
}
