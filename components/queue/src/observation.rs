use mrc_discovery_protocol::{TraceId,output::{Target,Kind}};
pub struct Publisher(crate::publication::Publisher);
impl Publisher {
 pub fn connect(targets:&[Target],trace:TraceId)->Self{Self(crate::publication::Publisher::new(targets,trace,"mrc-queue",mrc_reporting::instance_id()))}
 pub fn event(&mut self,event:&str){self.0.emit(Kind::Diagnostic,&serde_json::json!({"event":event}));}
}
