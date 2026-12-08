//! Adapt model operations to State's public executable contract, through Gate.
use crate::{contract::*,output};
use serde_json::{Value,json};
pub struct Call {
    pub gate_id:String,
 pub trace_id:protocol::TraceId,pub binary:AbsolutePath,pub request:Vec<u8>,
 pub correlation:Option<String>,pub operation:protocol::interfaces::state::Operation,
}
impl Call {
 pub fn prepare(trace_id:protocol::TraceId,op:Operation,correlation:Option<String>,targets:&[protocol::output::Target])->Result<Self,Value>{
        let _=correlation;let correlation=Some(mrc_reporting::fresh_id());
        let gate_id=mrc_reporting::fresh_id();
  let Operation::State(operation,cfg)=op else{unreachable!()};
  let mut input=serde_json::to_value(&operation).expect("State operation");
  let name=input.as_object_mut().expect("operation object").remove("op").expect("operation name");
  let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,"operation":name,
   "input":input,"config":{"database_path":cfg.state.database_path},"output_targets":targets});
  if let Some(id)=&correlation{request["request_id"]=json!(id);}
  let request=serde_json::from_value(request).expect("constructed State request");
  let adapter=protocol::interfaces::runtime_gate::AdapterRequest{socket_path:cfg.runtime_gate.socket_path,call:protocol::interfaces::runtime_gate::Request{
   protocol:protocol::interfaces::runtime_gate::Protocol::Gate,version:protocol::interfaces::runtime_gate::VERSION,id:gate_id.clone(),target:"state".into(),timeout_seconds:cfg.state.timeout_seconds,request}};
  let mut bytes=serde_json::to_vec(&adapter).expect("adapter request");
  if bytes.len()>MAX_REQUEST{return Err(output::failure("limit","request_limit",false));}bytes.push(b'\n');
  Ok(Self { gate_id,trace_id,binary:AbsolutePath(cfg.runtime_gate.adapter_binary.to_str().expect("validated path").into()),request:bytes,correlation,operation})
 }
 pub fn may_write(&self)->bool{matches!(self.operation,protocol::interfaces::state::Operation::ScopeCreate{})}
 pub fn validate(&self,bytes:&[u8])->Result<Value,protocol::codec::DecodeError>{
  use protocol::validation::Invalid;
  if bytes.last()!=Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n'){return Err(protocol::codec::DecodeError::Validation(Invalid("State product framing mismatch")));}
  let p:protocol::component::Product<Value>=protocol::codec::decode_detailed(bytes,MAX_RESPONSE+1)?;
  if p.trace_id!=self.trace_id || p.request_id!=self.correlation{return Err(protocol::codec::DecodeError::Validation(Invalid("State correlation mismatch")));}
  validate_result(&self.operation,&p.result).map_err(protocol::codec::DecodeError::Validation)?;
  Ok(output::completed(p.result))
 }
    pub fn failure(&self,reports:Option<&protocol::observation::ObservedReports>,exit:Option<i32>)->Result<Option<Value>,()> {
        let reports=reports.ok_or(())?;
        let terminal=reports.terminal_for("mrc-state",self.trace_id,self.correlation.as_deref(),exit).map_err(|_|())?;
        use protocol::message::ErrorOutcome;
        Ok(terminal.map(|t|{
            let mut failure=output::failure(match t.outcome{ErrorOutcome::Limit=>"limit",ErrorOutcome::Cancelled=>"cancelled",_=>"failed"},&t.code,t.settlement.is_some()||t.outcome==ErrorOutcome::DeliveryFailed);
            failure["causes"]=json!([t.report_id]);failure["dependencies"]=json!([reports.observation_ref]);failure
        }))
    }
}


fn validate_result(op:&protocol::interfaces::state::Operation,value:&Value)->Result<(),protocol::validation::Invalid>{
 use protocol::{interfaces::state as S,validation::{Invalid,Validate}};
 let invalid=Invalid("State result does not match requested identity, interval or page");
 match op {
  S::Operation::ScopeCreate{}=>{let result:S::ScopeResult=serde_json::from_value(value.clone()).map_err(|_|invalid)?;result.validate()?;},
  S::Operation::InteractionInspect{..} | S::Operation::InteractionRead{..} | S::Operation::HistoryList{..} | S::Operation::TraceList{..} => S::validate_bounded_read_result(op,value.clone())?,
  S::Operation::InteractionGet{interaction_id,scope_id,include_evidence}=>{
   let r=S::interaction_result(value.clone())?.interaction;
   if r.id!=*interaction_id || scope_id.as_ref().is_some_and(|s|r.scope_id.as_ref()!=Some(s)) || (!include_evidence && !r.evidence.is_empty()){return Err(invalid);}
  },
  S::Operation::HistoryRead{scope_id,after_ordinal,through_ordinal,limit,actor,include_evidence,projection}=>{
   let r=S::history_result(value.clone())?;
   if r.projection!=*projection {return Err(invalid);}
   if r.scope_id!=*scope_id || r.through_ordinal<*after_ordinal || through_ordinal.is_some_and(|n|n!=r.through_ordinal) || r.entries.len()>*limit{return Err(invalid);}
   let mut last=*after_ordinal;
   for e in &r.entries {
    let n=e.ordinal.ok_or(invalid)?;
    if e.scope_id.as_ref()!=Some(scope_id) || n<=last || n>r.through_ordinal || actor.as_ref().is_some_and(|a|a!=&e.actor) || (!include_evidence && !e.evidence.is_empty()){return Err(invalid);}last=n;
   }
   if r.next_after_ordinal.is_some_and(|n|r.entries.is_empty() || n!=last){return Err(invalid);}
  },
  S::Operation::HistoryIndex{scope_id,after_ordinal,through_ordinal,offset,..}=>{
   let r:S::HistoryIndexResult=serde_json::from_value(value.clone()).map_err(|_|invalid)?;
   if r.scope_id!=*scope_id || r.after_ordinal!=*after_ordinal || r.through_ordinal<*after_ordinal || through_ordinal.is_some_and(|n|n!=r.through_ordinal){return Err(invalid);}
   if let Some(e)=r.entry {S::identifier(&e.id)?;if offset.is_none_or(|n|n>=r.count) || e.ordinal<=*after_ordinal || e.ordinal>r.through_ordinal{return Err(invalid);}}
  },
  S::Operation::TraceRead{after_id,limit,..}=>{
   let r:S::Page<S::Interaction>=serde_json::from_value(value.clone()).map_err(|_|invalid)?;
   if r.entries.len()>*limit{return Err(invalid);}
   let mut last=after_id.as_deref();
   for e in &r.entries {e.validate()?;if last.is_some_and(|id|e.id.as_str()<=id){return Err(invalid);}last=Some(&e.id);}
   if r.next_after_id.as_deref().is_some_and(|id|r.entries.is_empty() || Some(id)!=last){return Err(invalid);}
  },
  _=>return Err(Invalid("unsupported State tool operation")),
 }
 Ok(())
}

#[cfg(test)]
mod tests {
 use super::*;
 pub(super) fn raw(op:&str,input:Value)->Value{json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":op,"input":input,"config":{"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},"state":{"database_path":"/state.sqlite"}}})}
 fn call(op:&str,input:Value)->Call{let r=Request::parse(raw(op,input)).unwrap();Call::prepare(r.trace_id,r.operation,None,&[]).unwrap()}
 fn interaction()->Value{json!({"id":"i","scope_id":"s","ordinal":1,"actor":{"kind":"user"},"input":"original 日本語","execution":{},"lifecycle":"pending","outcome":null,"conversation":null,"response":null,"legacy":null,"created_at":"now","finalized_at":null,"evidence":[]})}
 fn bytes(c:&Call,result:Value)->Vec<u8>{format!("{}\n",json!({"protocol":"mrc-component","version":1,"trace_id":c.trace_id,"request_id":c.correlation,"result":result})).into_bytes()}
 #[test] fn reads_use_public_state_contract_and_trusted_paths(){
  let c=call("state_history_read",json!({"scope_id":"s"}));assert!(!c.may_write());
  let a:protocol::interfaces::runtime_gate::AdapterRequest=serde_json::from_slice(&c.request).unwrap();
  assert_eq!(a.call.target,"state");
  let r=protocol::interfaces::state::Request::parse(serde_json::to_value(a.call.request).unwrap()).unwrap();
  assert_eq!(r.database_path,"/state.sqlite");assert!(matches!(r.operation,protocol::interfaces::state::Operation::HistoryRead{include_evidence:false,limit:16,..}));
  for key in ["database_path","runtime_gate","state","operation"] {let mut v=raw("state_history_read",json!({"scope_id":"s"}));v["input"][key]=json!("injected");assert!(Request::parse(v).is_err());}
 }
 #[test] fn mutations_and_invalid_bounds_rejected(){
  for op in ["database_init","interaction_record","interaction_settle","state_interaction_recover","state_database_migrate"]{assert!(Request::parse(raw(op,json!({}))).is_err());}
  for input in [json!({"scope_id":"s","limit":0}),json!({"scope_id":"s","limit":101}),json!({"scope_id":"s","after_ordinal":-1}),json!({"scope_id":"s","after_ordinal":3,"through_ordinal":2})]{assert!(Request::parse(raw("state_history_read",input)).is_err());}
 }
 #[test] fn history_checks_scope_order_actor_evidence_and_correlation(){
  let c=call("state_history_read",json!({"scope_id":"s","actor":{"kind":"user"}}));
  let good=json!({"scope_id":"s","through_ordinal":2,"entries":[interaction()],"next_after_ordinal":1});assert!(c.validate(&bytes(&c,good.clone())).is_ok());
  for (field,value) in [("scope_id",json!("wrong")),("ordinal",json!(3)),("actor",json!({"kind":"model","id":"other"})),("evidence",json!([{"source":"turn","data":{}}]))]{let mut bad=good.clone();bad["entries"][0][field]=value;assert!(c.validate(&bytes(&c,bad)).is_err());}
  let mut bad=good.clone();bad["next_after_ordinal"]=json!(2);assert!(c.validate(&bytes(&c,bad)).is_err());
  let mut v:Value=serde_json::from_slice(&bytes(&c,good)).unwrap();v["request_id"]=json!("wrong");assert!(c.validate(format!("{v}\n").as_bytes()).is_err());
 }
 #[test] fn interaction_and_trace_check_identity_and_cursor(){
  let c=call("state_interaction_get",json!({"interaction_id":"i","scope_id":"s"}));let good=json!({"interaction":interaction()});assert!(c.validate(&bytes(&c,good.clone())).is_ok());let mut bad=good;bad["interaction"]["id"]=json!("other");assert!(c.validate(&bytes(&c,bad)).is_err());
  let c=call("state_trace_read",json!({"trace_id":"12345678-1234-4234-8234-123456789abc"}));let mut good=json!({"entries":[interaction()],"next_after_id":"i"});assert!(c.validate(&bytes(&c,good.clone())).is_ok());good["next_after_id"]=json!("wrong");assert!(c.validate(&bytes(&c,good)).is_err());
 }
 #[test] fn index_and_discovery_are_read_only(){
  let c=call("state_history_index",json!({"scope_id":"s","offset":0}));let mut good=json!({"scope_id":"s","after_ordinal":0,"through_ordinal":1,"count":1,"entry":{"id":"i","ordinal":1}});assert!(c.validate(&bytes(&c,good.clone())).is_ok());good["entry"]["ordinal"]=json!(2);assert!(c.validate(&bytes(&c,good)).is_err());
  let defs=Operation::schema_definitions();assert_eq!(defs.len(),10);for (name,_,_,_) in defs {assert!(matches!(name,"scope_create"|"describe_tools"|"state_history_index"|"state_history_read"|"state_interaction_get"|"state_trace_read"|"state_history_list"|"state_trace_list"|"state_interaction_inspect"|"state_interaction_read"));}
 }
}

#[cfg(test)]mod scope_tests{
 use super::*;
 #[test]fn allocation_uses_public_operation_and_validates_uuid_receipt(){
  let schema=protocol::interfaces::tool_state::response_schema();
  assert!(schema["x-mrc-operation-results"].get("scope_create").is_some());
  assert!(schema["x-mrc-operation-results"].get("state_scope_create").is_none());
  let raw=super::tests::raw("scope_create",json!({}));
  let r=Request::parse(raw.clone()).unwrap();let p=Call::prepare(r.trace_id,r.operation,Some("id".into()),&[]).unwrap();
  assert!(p.may_write());
  let adapter:protocol::interfaces::runtime_gate::AdapterRequest=serde_json::from_slice(&p.request).unwrap();
  let request=serde_json::to_value(adapter.call.request).unwrap();
  assert_eq!(request["operation"],"scope_create");assert_eq!(request["input"],json!({}));
  let id="12345678-1234-4234-8234-123456789abc".to_owned();let bytes=|result:Value|format!("{}\n",json!({"protocol":"mrc-component","version":1,"trace_id":p.trace_id,"request_id":p.correlation,"result":result})).into_bytes();
  assert_eq!(p.validate(&bytes(json!({"scope_id":id}))).unwrap()["result"]["scope_id"],id);
  for result in [json!({"scope_id":"not-uuid"}),json!({"scope_id":""}),json!({"scope_id":id,"goal_id":"hidden"})]{assert!(p.validate(&bytes(result)).is_err());}
  let mut bad=raw;bad["input"]["scope_id"]=json!("caller");assert!(Request::parse(bad).is_err());
 }
}
