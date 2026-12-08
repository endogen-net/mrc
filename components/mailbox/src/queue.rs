use protocol::{TraceId,interfaces::mailbox::*};

struct Submission {
 message:Message,
 correlation:LiveCorrelation,
 consumed:bool,
 retention_released:bool,
 response_bound:Option<usize>,
 outcome:Option<LiveOutcome>,
}
pub(crate) struct Queue {
 pub position:Option<serde_json::Value>,
 position_bytes:usize,
 pub component:String,
 pub closed:bool,
 messages:Vec<Submission>,
 bytes:usize,
}
impl Queue {
 pub fn new(component:String)->Self{Self{position:None,position_bytes:0,component,closed:false,messages:vec![],bytes:0}}
 pub fn bytes(&self)->usize{self.bytes+self.position_bytes}
 pub fn publish(&mut self,position:serde_json::Value,remaining:usize)->Result<(),&'static str>{
  let bytes=serde_json::to_vec(&position).map_err(|_|"input_invalid")?.len();
  if bytes>remaining+self.position_bytes{return Err("response_limit");}
  self.position_bytes=bytes;self.position=Some(position);Ok(())
 }
 /// Pending delivery is retained even after the requester ends observation.
 pub fn submit(&mut self,mailbox_id:Reference,instance_id:TraceId,id:TraceId,description:&LiveDescription,interface:String,version:u32,command:serde_json::Value,service_remaining:usize)->Result<(),&'static str>{
  if description.interface!=interface||description.version!=version{return Err("conflict");}
  let operation=command.get("type").and_then(|v|v.as_str()).ok_or("input_invalid")?.to_owned();
  let correlation=LiveCorrelation{mailbox_id,instance_id,submission_id:id,interface,version,operation};
  if let Some(old)=self.messages.iter().find(|s|s.message.submission_id==id){return if old.message.command==command&&old.correlation==correlation{Ok(())}else{Err("input_invalid")};}
  if self.closed{return Err("session_failed");}
  let response_bound=description.response_bound(&correlation.operation).map_err(|_|"input_invalid")?;
  let size=serde_json::to_vec(&command).map_err(|_|"input_invalid")?.len().saturating_add(response_bound.unwrap_or(0));
  if self.messages.len()>=MAX_MESSAGES||self.bytes.saturating_add(size)>MAX_BYTES||size>service_remaining{return Err("response_limit");}
  self.bytes+=size;
  self.messages.push(Submission{message:Message{submission_id:id,command},correlation,consumed:false,retention_released:false,response_bound,outcome:None});Ok(())
 }
 pub fn ack(&mut self,ids:&[TraceId])->Result<(),&'static str>{
  if ids.iter().any(|id|!self.messages.iter().any(|s|s.message.submission_id==*id)){return Err("input_invalid");}
  for s in &mut self.messages {if ids.contains(&s.message.submission_id){s.consumed=true;}}
  let mut index=0;
  while index<self.messages.len(){
   if self.messages[index].consumed&&self.messages[index].retention_released{self.remove_submission(index);}else{index+=1;}
  }
  Ok(())
 }
 pub fn respond(&mut self,correlation:&LiveCorrelation,outcome:LiveOutcome)->Result<(),&'static str>{
  if self.closed{return Err("session_failed");}
  let s=self.messages.iter_mut().find(|s|s.message.submission_id==correlation.submission_id).ok_or("not_found")?;
  if &s.correlation!=correlation{return Err("conflict");}
  let bound=s.response_bound.ok_or("input_invalid")?;
  if serde_json::to_vec(&outcome).map_err(|_|"input_invalid")?.len()>bound{return Err("response_limit");}
  if let Some(old)=&s.outcome{return if old==&outcome{Ok(())}else{Err("conflict")};}
  s.consumed=true;s.outcome=Some(outcome);Ok(())
 }
 pub fn observe(&self,correlation:&LiveCorrelation)->Result<LiveObservation,&'static str>{
  let s=self.messages.iter().find(|s|s.message.submission_id==correlation.submission_id).ok_or("not_found")?;
  if &s.correlation!=correlation{return Err("conflict");}
  if s.retention_released{return Err("not_found");}
  Ok(LiveObservation{correlation:s.correlation.clone(),closed:self.closed,consumed:s.consumed,response_promised:s.response_bound.is_some(),outcome:s.outcome.clone()})
 }
 /// End requester observation. Pending receipt-only delivery survives until ack;
 /// owner replies require a terminal outcome. Never reuse or replay released IDs.
 pub fn release_submission(&mut self,correlation:&LiveCorrelation)->Result<(),&'static str>{
  let index=self.messages.iter().position(|s|s.message.submission_id==correlation.submission_id).ok_or("not_found")?;
  let submission=&self.messages[index];
  if &submission.correlation!=correlation{return Err("conflict");}
  if submission.response_bound.is_some()&&submission.outcome.is_none(){return Err("conflict");}
  if submission.consumed{self.remove_submission(index);}else{self.messages[index].retention_released=true;}
  Ok(())
 }
 fn remove_submission(&mut self,index:usize){
  let submission=self.messages.remove(index);
  let size=serde_json::to_vec(&submission.message.command).expect("stored JSON").len()+submission.response_bound.unwrap_or(0);
  self.bytes=self.bytes.checked_sub(size).expect("reserved bytes");
 }
 pub fn finish_if_empty(&mut self){if self.messages.iter().all(|s|s.consumed&&(s.response_bound.is_none()||s.outcome.is_some())){self.closed=true;}}
 pub fn snapshot(&self,mailbox_id:Reference,id:TraceId)->Reply{Reply::Snapshot{position:self.position.clone(),mailbox_id,instance_id:id,component:self.component.clone(),closed:self.closed,
  pending:self.messages.iter().filter(|s|!s.consumed).map(|s|s.message.clone()).collect(),
  acknowledged:self.messages.iter().filter(|s|s.consumed).map(|s|s.message.submission_id).collect()}}
}
#[cfg(test)] mod tests {
 use super::*;
 fn id(n:usize)->TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
 fn description()->LiveDescription{LiveDescription{component:"test".into(),interface:"test".into(),version:1,response:None,max_response_bytes:None,
  schema:serde_json::json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","properties":{"type":{"const":"op"}},"required":["type"]})}}
 #[test] fn receipts_are_atomic_bounded_and_opaque(){
  let mut q=Queue::new("test".into());let d=description();let value=serde_json::json!({"type":"op","opaque":{"owner_data":7}});
  assert_eq!(q.submit(Reference{service_id:id(99),allocation:1.try_into().unwrap()},id(1),id(2),&d,"test".into(),1,value.clone(),0),Err("response_limit"));assert_eq!(q.bytes(),0);
  q.submit(Reference{service_id:id(99),allocation:1.try_into().unwrap()},id(1),id(2),&d,"test".into(),1,value.clone(),MAX_SERVICE_BYTES).unwrap();
  assert_eq!(q.ack(&[id(2),id(3)]),Err("input_invalid"));
  assert!(matches!(q.snapshot(Reference{service_id:id(99),allocation:1.try_into().unwrap()},id(1)),Reply::Snapshot{pending,acknowledged,..} if pending.len()==1&&acknowledged.is_empty()));
  q.ack(&[id(2)]).unwrap();
  q.submit(Reference{service_id:id(99),allocation:1.try_into().unwrap()},id(1),id(2),&d,"test".into(),1,value.clone(),0).unwrap();
  assert_eq!(q.submit(Reference{service_id:id(99),allocation:1.try_into().unwrap()},id(1),id(2),&d,"test".into(),1,serde_json::json!({"type":"op","different":true}),MAX_SERVICE_BYTES),Err("input_invalid"));
  assert_eq!(q.submit(Reference{service_id:id(99),allocation:1.try_into().unwrap()},id(1),id(3),&d,"test".into(),2,value,MAX_SERVICE_BYTES),Err("conflict"));
  q.finish_if_empty();assert!(q.closed);
 }
}
#[cfg(test)] mod release_tests {
 use super::*;
 fn id(n:usize)->TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
 #[test] fn receipt_release_preserves_pending_delivery_and_reclaims_exact_bytes_in_either_order(){
  let description=LiveDescription{component:"fixture".into(),interface:"test".into(),version:1,response:None,max_response_bytes:None,
   schema:serde_json::json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","properties":{"type":{"const":"notice"}},"required":["type"],"additionalProperties":false})};
  let mailbox_id=Reference{service_id:id(99),allocation:1.try_into().unwrap()};let mut queue=Queue::new("fixture".into());
  for (n,release_first) in [(1,true),(2,false)]{
   let correlation=LiveCorrelation{mailbox_id,instance_id:id(0),submission_id:id(n),interface:"test".into(),version:1,operation:"notice".into()};
   queue.submit(mailbox_id,id(0),id(n),&description,"test".into(),1,serde_json::json!({"type":"notice"}),MAX_SERVICE_BYTES).unwrap();
   let reserved=queue.bytes();assert!(reserved>0);
   if release_first{
    queue.release_submission(&correlation).unwrap();assert_eq!(queue.bytes(),reserved);assert!(!queue.messages[0].consumed);
    assert_eq!(queue.ack(&[id(n),id(999)]),Err("input_invalid"));assert!(!queue.messages[0].consumed);assert_eq!(queue.bytes(),reserved);
    queue.ack(&[id(n)]).unwrap();
   }else{
    queue.ack(&[id(n)]).unwrap();assert!(queue.observe(&correlation).unwrap().consumed);assert_eq!(queue.bytes(),reserved);
    queue.release_submission(&correlation).unwrap();
   }
   assert_eq!(queue.bytes(),0);assert!(queue.messages.is_empty());assert!(!queue.closed);
  }
 }
 #[test] fn release_only_completed_exact_replies_reclaims_capacity_without_closing_instance(){
  let d=protocol::interfaces::wizard_live::description();let mut queue=Queue::new("wizard".into());
  let outcome=LiveOutcome::Result{value:serde_json::json!({"type":"queued"})};
  for n in 1..=100 {
   let correlation=LiveCorrelation{mailbox_id:Reference{service_id:id(99),allocation:1.try_into().unwrap()},instance_id:id(0),submission_id:id(n),interface:d.interface.clone(),version:d.version,operation:"submit".into()};
   queue.submit(Reference{service_id:id(99),allocation:1.try_into().unwrap()},id(0),id(n),&d,d.interface.clone(),d.version,serde_json::json!({"type":"submit","text":"hello"}),MAX_SERVICE_BYTES).unwrap();
   let reserved=queue.bytes();assert!(reserved>0);
   assert_eq!(queue.release_submission(&correlation),Err("conflict"));assert_eq!(queue.bytes(),reserved);
   queue.ack(&[id(n)]).unwrap();assert_eq!(queue.release_submission(&correlation),Err("conflict"));
   queue.respond(&correlation,outcome.clone()).unwrap();
   let mut wrong=correlation.clone();wrong.operation="context".into();assert_eq!(queue.release_submission(&wrong),Err("conflict"));
   assert_eq!(queue.observe(&correlation).unwrap().outcome,Some(outcome.clone()));
   queue.release_submission(&correlation).unwrap();assert_eq!(queue.bytes(),0);assert!(!queue.closed);
   assert!(queue.observe(&correlation).is_err());assert_eq!(queue.release_submission(&correlation),Err("not_found"));
  }
 }
}
