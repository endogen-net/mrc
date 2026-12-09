//! Host composition adapter. Queue storage and forwarding belong to Mailbox.
use protocol::{TraceId, interfaces::mailbox as wire};
use mrc_wire_host::host::Reply;
#[derive(Clone)] pub(crate) struct Mailbox {client:mrc_mailbox::client::Client,id:TraceId,pub mailbox_id:wire::Reference,pub set_id:wire::Reference}
impl Mailbox {
 pub fn allocate(client:mrc_mailbox::client::Client,id:TraceId)->Result<Self,Reply>{
  let set_id=match Self::exchange(&client,id,wire::Command::CreateSet{})?{wire::Reply::CreatedSet{set_id}=>set_id,_=>return Err(Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:true})};
  match Self::exchange(&client,id,wire::Command::Create{instance_id:id,component:"runtime".into(),set_id:Some(set_id)}) {
   Ok(wire::Reply::Created{mailbox_id,instance_id}) if instance_id==id&&mailbox_id.service_id==set_id.service_id=>Ok(Self{client,id,mailbox_id,set_id}),
   result=>{
    // No invocation has started. Close the known set even if allocation's
    // reply was lost; never retry creation. Removal rejects unknown members.
    let _=Self::exchange(&client,id,wire::Command::CloseSet{set_id});
    let _=Self::exchange(&client,id,wire::Command::RemoveSet{set_id});
    Err(match result{Err(e)=>e,_=>Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:true}})
   }
  }
 }
 fn call(&self,command:wire::Command)->Result<wire::Reply,Reply>{
  Self::exchange(&self.client,self.id,command)
 }
 fn exchange(client:&mrc_mailbox::client::Client,id:TraceId,command:wire::Command)->Result<wire::Reply,Reply>{
  let mailbox_id=command.mailbox();let set_id=match &command{wire::Command::CloseSet{set_id}|wire::Command::RemoveSet{set_id}|wire::Command::Discover{set_id,..}=>Some(*set_id),_=>None};
  match client.response(id,command){
   Ok(wire::Response{reply:wire::Reply::Error{code,uncertain},report_id,..})=>{
    let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(Some(id),None,Some("mailbox".into()));
    let mut facts=serde_json::Map::new();facts.insert("effects_uncertain".into(),uncertain.into());
    facts.insert("mailbox_id".into(),serde_json::json!(mailbox_id));facts.insert("set_id".into(),serde_json::json!(set_id));
    if let Ok(mut header)=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,code.as_str(),"Mailbox service rejected operation",facts){
     header.causes=report_id.map(|id|vec![id]);let _=context.emit(header);
    }
    Err(Reply::Error{code,uncertain})
   },
   Ok(response)=>Ok(response.reply),
   Err(e)=>{
    let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(Some(id),None,Some("mailbox".into()));
    let mut facts=mrc_reporting::io_facts(&e);facts.insert("mailbox_id".into(),serde_json::json!(mailbox_id));facts.insert("set_id".into(),serde_json::json!(set_id));
    let _=context.error("control_transport_failed","Mailbox exchange failed",facts,None,true);
    Err(Reply::Error{code:"dependency_error".parse().unwrap(),uncertain:true})
   }
  }
 }
 fn accept(&self,command:wire::Command)->Result<(),Reply>{match self.call(command)?{wire::Reply::Accepted=>Ok(()),_=>Err(Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:true})}}
 pub fn push(&self,submission_id:TraceId,interface:String,version:u32,command:serde_json::Value)->Result<(),Reply>{self.accept(wire::Command::Submit{mailbox_id:self.mailbox_id,instance_id:self.id,submission_id,interface,version,command})}
 #[cfg(test)]
 pub fn ack(&self,ids:&[TraceId])->Result<(),Reply>{self.accept(wire::Command::Ack{mailbox_id:self.mailbox_id,instance_id:self.id,submission_ids:ids.to_vec()})}
 pub fn close(&self)->Result<(),Reply>{
  self.accept(wire::Command::CloseSet{set_id:self.set_id})?;
  for member in self.discover(None,0)?.members{self.accept(wire::Command::Retire{mailbox_id:member.mailbox_id,instance_id:member.instance_id})?;}
  Ok(())
 }
 #[cfg(test)] pub fn redirected(&self,client:mrc_mailbox::client::Client)->Self{Self{client,..self.clone()}}
 pub fn report_release_failure(&self,code:&str,uncertain:bool){
  let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(Some(self.id),None,Some("mailbox_release".into()));
  let facts=serde_json::json!({"mailbox_id":self.mailbox_id,"set_id":self.set_id,"effects_uncertain":uncertain}).as_object().unwrap().clone();
  let _=context.error(code,"Completed activity Mailbox release incomplete; references retained in this report",facts,None,uncertain);
 }
 pub fn remove(&self)->Result<(),Reply>{
  for member in self.discover(None,0)?.members{self.accept(wire::Command::Remove{mailbox_id:member.mailbox_id,instance_id:member.instance_id})?;}
  self.accept(wire::Command::RemoveSet{set_id:self.set_id})
 }
 pub fn discover(&self,after:Option<wire::DiscoveryCursor>,wait_ms:u16)->Result<wire::DiscoverySnapshot,Reply>{
  match self.call(wire::Command::Discover{set_id:self.set_id,after,wait_ms})?{
   wire::Reply::Discovery{snapshot} if snapshot.cursor.set_id==self.set_id=>Ok(snapshot),
   _=>Err(Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:false}),
  }
 }
 pub fn submit_member(&self,mailbox_id:wire::Reference,instance_id:TraceId,submission_id:TraceId,interface:String,version:u32,command:serde_json::Value)->Result<(),Reply>{
  let snapshot=self.discover(None,0)?;
  if !snapshot.active().any(|m|m.instance_id==instance_id&&m.mailbox_id==mailbox_id){return Err(Reply::Error{code:"not_found".parse().unwrap(),uncertain:false});}
  self.accept(wire::Command::Submit{mailbox_id,instance_id,submission_id,interface,version,command})
 }
 pub fn observe(&self,correlation:wire::LiveCorrelation,wait_ms:u16)->Reply{
  // Retained closed members remain observable; discovery membership, not activity
  // running state, determines scope. Removal ends retention explicitly.
  let snapshot=match self.discover(None,0){Ok(s)=>s,Err(e)=>return e};
  if !snapshot.members.iter().any(|m|m.instance_id==correlation.instance_id&&m.mailbox_id==correlation.mailbox_id){return Reply::Error{code:"not_found".parse().unwrap(),uncertain:false};}
  match self.call(wire::Command::Observe{correlation:correlation.clone(),wait_ms}){
   Ok(wire::Reply::Observation{observation}) if observation.correlation==correlation=>Reply::LiveObservation{observation},
   Err(e)=>e,_=>Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:false},
  }
 }
 pub fn release_submission(&self,correlation:wire::LiveCorrelation)->Reply{
  let snapshot=match self.discover(None,0){Ok(s)=>s,Err(e)=>return e};
  if !snapshot.members.iter().any(|m|m.instance_id==correlation.instance_id&&m.mailbox_id==correlation.mailbox_id){return Reply::Error{code:"not_found".parse().unwrap(),uncertain:false};}
  self.accept(wire::Command::ReleaseSubmission{correlation}).map(|_|Reply::Accepted{}).unwrap_or_else(|e|e)
 }
 pub fn is_open(&self)->Result<bool,Reply>{match self.call(wire::Command::Inspect{mailbox_id:self.mailbox_id,instance_id:self.id})?{
  wire::Reply::Snapshot{mailbox_id,instance_id,closed,..} if instance_id==self.id&&mailbox_id==self.mailbox_id=>Ok(!closed),
  _=>Err(Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:true}),
 }}
 pub fn consumption(&self,submission_id:TraceId)->Result<Option<bool>,Reply>{
  match self.call(wire::Command::AwaitConsumption{mailbox_id:self.mailbox_id,instance_id:self.id,submission_id,wait_ms:1000})?{
   wire::Reply::Snapshot{mailbox_id,instance_id,closed,acknowledged,..} if instance_id==self.id&&mailbox_id==self.mailbox_id=>Ok(if acknowledged.contains(&submission_id){Some(true)}else if closed{Some(false)}else{None}),
   _=>Err(Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:true}),
  }
 }
 pub fn describe(&self)->Reply{match self.call(wire::Command::Describe{mailbox_id:self.mailbox_id,instance_id:self.id}){
  Ok(wire::Reply::Description{mailbox_id,instance_id,component,closed,description}) if instance_id==self.id&&mailbox_id==self.mailbox_id=>Reply::MailboxDescription{mailbox_id,invocation_id:instance_id,component,closed,description},
  Err(reply)=>reply,_=>Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:true},
 }}
 pub fn reply(&self)->Reply{self.snapshot(wire::Command::Inspect{mailbox_id:self.mailbox_id,instance_id:self.id})}
 fn snapshot(&self,command:wire::Command)->Reply{
  match self.call(command){
   Ok(wire::Reply::Snapshot{mailbox_id,instance_id,component,closed,pending,acknowledged,position}) if instance_id==self.id&&mailbox_id==self.mailbox_id=>
    Reply::Mailbox{invocation_id:self.id,component,closed,pending,acknowledged,position},
   Err(reply)=>reply,_=>Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:true},
  }
 }
}
