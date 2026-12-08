//! Domain-owned lifecycle payloads over selected live outputs.
use mrc_discovery_protocol::{output::{Target,Kind},TraceId};
pub struct Publisher(crate::publication::Publisher);
impl Publisher {
 pub fn connect(targets:&[Target],instance:&str,trace:TraceId)->Self {Self(crate::publication::Publisher::new(targets,trace,crate::contract::COMPONENT,instance))}
 pub fn event(&mut self,event:&str,code:Option<&str>) {self.0.emit(Kind::Diagnostic,&serde_json::json!({"event":event,"error_code":code}));}
}
