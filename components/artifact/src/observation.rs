use mrc_discovery_protocol::output::{Target,Kind};
#[derive(Clone,Copy,serde::Serialize)]
#[serde(rename_all="snake_case")]
pub enum Operation {Append,Allocate,Index,Refresh,Retrieve,RetrieveMany}
pub struct Session(mrc_artifact::publication::Publisher);
impl Session {
 pub fn new(targets:&[Target],instance:&str,trace:mrc_discovery_protocol::TraceId)->Self{Self(mrc_artifact::publication::Publisher::new(targets,trace,"mrc-artifact",instance))}
 pub fn started(&mut self,operation:Operation){self.0.emit(Kind::Diagnostic,&serde_json::json!({"event":"started","operation":operation}));}
 pub fn finished(&mut self,operation:Operation,response:&mrc_artifact::protocol::Outcome){self.0.emit(Kind::Diagnostic,&serde_json::json!({"event":"outcome","operation":operation,"status":match response.status {mrc_artifact::protocol::Status::Completed=>"completed",mrc_artifact::protocol::Status::Failed=>"failed",mrc_artifact::protocol::Status::Cancelled=>"cancelled",mrc_artifact::protocol::Status::Limit=>"limit"},"error_code":response.error.as_ref().map(|e|e.code)}));}
}
