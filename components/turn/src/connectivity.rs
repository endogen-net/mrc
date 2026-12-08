//! Component-owned diagnostic output adapter.
use protocol::output::{Target,Kind};
pub struct Connection { publisher:crate::publication::Publisher, instance_id:String }
impl Connection {
 pub fn instance_id(&self)->&str {&self.instance_id}
 pub async fn attempt(targets:&[Target],instance:&str,trace:protocol::TraceId)->Option<Self> {
  Some(Self{publisher:crate::publication::Publisher::new(targets,trace,"mrc-turn",instance),instance_id:instance.into()})
 }
 pub fn data(&mut self,surface:&str,payload:&impl serde::Serialize){self.publisher.emit_surface(Kind::Data,surface,payload);}
 pub fn publish(&mut self,payload:&impl serde::Serialize) {self.publisher.emit(Kind::Diagnostic,payload);}
}
