use protocol::output::{Target,Kind};
/// Only fixed vocabulary and counts/flags: no caller IDs, paths, arguments,
/// dependency errors, tool output, or retained evidence enter observations.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    OperationStarted {
        operation: &'static str,
    },
    ToolStarted {
        call_index: usize,
    },
    ToolFinished {
        call_index: usize,
        status: &'static str,
        settled: bool,
        effects_uncertain: bool,
    },
    Outcome {
        status: &'static str,
        completed_calls: usize,
        effects_uncertain: bool,
    },
    Failure {
        code: &'static str,
        effects_uncertain: bool,
    },
}

pub struct Connection {publisher:crate::publication::Publisher,instance_id:String}
impl Connection {
 pub fn instance_id(&self)->&str{&self.instance_id}
 pub fn publish(&mut self,payload:&Event){self.publisher.emit_state(Kind::Data,"progress",payload);}
}
pub async fn connect(targets:&[Target],trace_id:protocol::TraceId)->Option<Connection>{
 let instance_id=mrc_reporting::instance_id().to_owned();
 Some(Connection{publisher:crate::publication::Publisher::new(targets,trace_id,"mrc-execute",&instance_id),instance_id})
}
