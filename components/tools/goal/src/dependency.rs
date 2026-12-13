//! Adapt model operations to Goal's public executable contract, through Gate.
use crate::{contract::*,output};
use serde_json::{Value,json};
pub struct Call {
    pub gate_id:String,
 pub trace_id:protocol::TraceId,pub binary:AbsolutePath,pub request:Vec<u8>,
 pub correlation:Option<String>,pub operation:mrc_wire_session::goal::Operation,
}
impl Call {
 pub fn prepare(trace_id:protocol::TraceId,op:Operation,correlation:Option<String>,targets:&[protocol::output::Target])->Result<Self,Value>{
        let _=correlation;let correlation=Some(mrc_reporting::fresh_id());
        let gate_id=mrc_reporting::fresh_id();
  let Operation::Goal(operation,cfg)=op else{unreachable!()};
  let mut input=serde_json::to_value(&operation).expect("Goal operation");
  let name=input.as_object_mut().expect("operation object").remove("op").expect("operation name");
  let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,"operation":name,
   "input":input,"config":{"database_path":cfg.goal.database_path},"output_targets":targets});
  if let Some(id)=&correlation{request["request_id"]=json!(id);}
  let request=serde_json::from_value(request).expect("constructed Goal request");
  let adapter=protocol::interfaces::runtime_gate::AdapterRequest{socket_path:cfg.runtime_gate.socket_path,call:protocol::interfaces::runtime_gate::Request{
   protocol:protocol::interfaces::runtime_gate::Protocol::Gate,version:protocol::interfaces::runtime_gate::VERSION,id:gate_id.clone(),target:"goal".into(),timeout_seconds:cfg.goal.timeout_seconds,request}};
  let mut bytes=serde_json::to_vec(&adapter).expect("adapter request");
  if bytes.len()>MAX_REQUEST{return Err(output::failure("limit","request_limit",false));}bytes.push(b'\n');
  Ok(Self { gate_id,trace_id,binary:AbsolutePath(cfg.runtime_gate.adapter_binary.to_str().expect("validated path").into()),request:bytes,correlation,operation})
 }
 pub fn may_write(&self)->bool{!matches!(self.operation,mrc_wire_session::goal::Operation::GoalList{..}|mrc_wire_session::goal::Operation::GoalGet{..}|mrc_wire_session::goal::Operation::GoalPathList{..}|mrc_wire_session::goal::Operation::GoalPathGet{..})}
 pub fn validate(&self,bytes:&[u8])->Result<Value, protocol::codec::DecodeError>{
  if bytes.last()!=Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n'){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("goal product does not match required framing, correlation, operation or receipt")));}
  let product:protocol::component::Product<Value>=protocol::codec::decode_detailed(bytes,MAX_RESPONSE+1)?;
  if product.trace_id!=self.trace_id||product.request_id!=self.correlation{return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("goal product does not match required framing, correlation, operation or receipt")));}
  mrc_wire_session::goal::validate_result(&self.operation,&product.result).map_err(protocol::codec::DecodeError::Validation)?;
  use mrc_wire_session::goal::{Operation as G,Selector};
  // Definition writes may rename a Goal selected by name. Validate the saved
  // definition against the replacement, not against that old selector name.
  if let G::GoalCreate{definition}|G::GoalUpdate{definition,..}=&self.operation {
   let result:mrc_wire_session::goal::GoalResult=serde_json::from_value(product.result.clone()).map_err(protocol::codec::DecodeError::Shape)?;
   let revision_matches=match &self.operation {
    G::GoalCreate{..}=>result.goal.revision==0 && result.goal.active,
    G::GoalUpdate{goal,expected_revision,..}=>{
     !matches!(goal,Selector::Id{id} if id!=&result.goal.id)
      && expected_revision.and_then(|r|r.checked_add(1))==Some(result.goal.revision)
    },
    _=>unreachable!(),
   };
   // Locations are associations, not an ordered selection. Goal returns them
   // in its canonical order, which need not match the write request's order.
   let mut expected=definition.clone();
   let mut saved=result.goal.definition;
   expected.locations.sort_by(|a,b|(&a.host,&a.path).cmp(&(&b.host,&b.path)));
   saved.locations.sort_by(|a,b|(&a.host,&a.path).cmp(&(&b.host,&b.path)));
   if !revision_matches || serde_json::to_value(saved).unwrap()!=serde_json::to_value(expected).unwrap(){
    return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("goal definition receipt mismatch")));
   }
   return Ok(output::completed(product.result));
  }
  // The owner validates the complete record before the adapter projects it.
  if matches!(self.operation,G::GoalList{..}) {
   let page:mrc_wire_session::state::Page<mrc_wire_session::goal::Goal>=serde_json::from_value(product.result).map_err(protocol::codec::DecodeError::Shape)?;
   let entries=page.entries.into_iter().map(|g|Navigation {
    id:g.id, name:g.definition.name, active:g.active, revision:g.revision,
    scope_id:g.definition.scope_id, runtime_ref:g.definition.runtime_ref, session_id:g.resources.session_id,
   }).collect::<Vec<_>>();
   return Ok(output::completed(json!({"entries":entries,"next_after_id":page.next_after_id})));
  }
  if matches!(self.operation,G::GoalCommandsSet{..}|G::GoalCommandSet{..}|G::GoalCommandRemove{..}) {
   let result:mrc_wire_session::goal::GoalResult=serde_json::from_value(product.result).map_err(protocol::codec::DecodeError::Shape)?;
   let mut receipt=CommandReceipt{goal_id:result.goal.id,revision:result.goal.revision,
    command_count:result.goal.commands.len(),saved:None,removed:None};
   match &self.operation {
    G::GoalCommandSet{command,..}=>receipt.saved=Some(command.name.clone()),
    G::GoalCommandRemove{name,..}=>receipt.removed=Some(name.clone()),
    _=>{}
   }
   return Ok(output::completed(json!(receipt)));
  }
  let goal=match &self.operation{G::GoalResourcesSet{goal,..}|G::GoalActiveSet{goal,..}|G::GoalGet{goal}|G::GoalPathList{goal}|G::GoalPathGet{goal,..}|G::GoalPathAdd{goal,..}|G::GoalPathUpdate{goal,..}|G::GoalPathRemove{goal,..}=>goal,_=>unreachable!()};
  if !matches!(self.operation,G::GoalPathRemove{..}) {
   if let Selector::Id{id}=goal{if (if matches!(self.operation,G::GoalGet{..}|G::GoalResourcesSet{..}|G::GoalActiveSet{..}) {product.result["goal"]["id"].as_str()} else {product.result["goal_id"].as_str()})!=Some(id){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("goal product does not match required framing, correlation, operation or receipt")));}}
  }
  if let (G::GoalGet{..}|G::GoalResourcesSet{..}|G::GoalActiveSet{..},Selector::Name{name})=(&self.operation,goal) {
   if product.result["goal"]["name"].as_str()!=Some(name) {return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("goal product does not match required framing, correlation, operation or receipt")));}
  }
  if let G::GoalPathAdd{definition,..}|G::GoalPathUpdate{definition,..}=&self.operation{
   let result:mrc_wire_session::goal::PathResult=serde_json::from_value(product.result.clone()).map_err(protocol::codec::DecodeError::Shape)?;
   if serde_json::to_value(result.entry.definition).unwrap()!=serde_json::to_value(definition).unwrap(){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("goal product does not match required framing, correlation, operation or receipt")));}
  }
  Ok(output::completed(product.result))
 }
    pub fn failure(&self,reports:Option<&protocol::observation::ObservedReports>,exit:Option<i32>)->Result<Option<Value>,()> {
        let reports=reports.ok_or(())?;
        let terminal=reports.terminal_for("mrc-goal",self.trace_id,self.correlation.as_deref(),exit).map_err(|_|())?;
        use protocol::message::ErrorOutcome;
        Ok(terminal.map(|t|{
            let mut failure=output::failure(match t.outcome{ErrorOutcome::Limit=>"limit",ErrorOutcome::Cancelled=>"cancelled",_=>"failed"},&t.code,t.settlement.is_some()||t.outcome==ErrorOutcome::DeliveryFailed);
            failure["causes"]=json!([t.report_id]);failure["dependencies"]=json!([reports.observation_ref]);failure
        }))
    }
}

#[cfg(test)]
mod tests {
 use super::*;
pub(super) fn raw()->Value{json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"goal_path_add","input":{"definition":{"path":"/srv/project","working_directory":true}},"config":{"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},"goal":{"database_path":"/goal.db","current_goal":{"id":"bound"}}}})}
 fn call()->Call{let r=Request::parse(raw()).unwrap();Call::prepare(r.trace_id,r.operation,Some("id".into()),&[]).unwrap()}
 #[test]
 fn binding_and_public_request_stay_separate_from_model_input(){
  let call=call();let v:Value=serde_json::from_slice(&call.request).unwrap();
  assert_eq!(v["call"]["target"],"goal");
  // Decode the adapter through its public shape rather than depending on field order.
  let adapter:protocol::interfaces::runtime_gate::AdapterRequest=serde_json::from_slice(&call.request).unwrap();
  let request=serde_json::to_value(adapter.call.request).unwrap();
  assert_eq!(request["operation"],"goal_path_add");assert_eq!(request["input"]["goal"]["id"],"bound");assert_eq!(request["config"]["database_path"],"/goal.db");
  for key in ["database_path","runtime_gate","current_goal"]{let mut bad=raw();bad["input"][key]=json!("override");assert!(Request::parse(bad).is_err());}
  let mut missing=raw();missing["config"]["goal"].as_object_mut().unwrap().remove("current_goal");assert!(Request::parse(missing.clone()).is_err());
  missing["input"]["goal"]=json!({"name":"explicit"});assert!(Request::parse(missing).is_ok());
 }
 #[test]
 fn receipts_match_operation_identity_and_content(){
  let call=call();let good=json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,"request_id":call.correlation,"result":{"goal_id":"bound","entry":{"id":"entry","path":"/srv/project","working_directory":true}}});
  let bytes=|v:&Value|{let mut b=serde_json::to_vec(v).unwrap();b.push(b'\n');b};
  assert!(call.validate(&bytes(&good)).is_ok());
  for (field,value) in [("goal_id",json!("other")),("entry",json!({"id":"entry","path":"/wrong","working_directory":true}))]{let mut bad=good.clone();bad["result"][field]=value;assert!(call.validate(&bytes(&bad)).is_err());}
  let mut bad=good.clone();bad["request_id"]=json!("other");assert!(call.validate(&bytes(&bad)).is_err());
  assert!(call.validate(&serde_json::to_vec(&good).unwrap()).is_err());
 }
}

#[cfg(test)]
mod active_tests {
 use super::*;
 #[test]
 fn active_update_uses_guard_and_checks_receipt() {
  let mut raw=super::tests::raw();raw["operation"]=json!("goal_active_set");
  raw["input"]=json!({"active":false,"expected_revision":2});
  let req=Request::parse(raw.clone()).unwrap();
  let call=Call::prepare(req.trace_id,req.operation,Some("id".into()),&[]).unwrap();
  assert!(call.may_write());
  let mut response=json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,"request_id":call.correlation,"result":{"goal":{"active":false,"id":"bound","revision":3,"name":"/g","instructions":"test","locations":[],"scope_id":"s","runtime_ref":"r"}}});
  let bytes=|v:&Value|format!("{v}\n").into_bytes();
  assert!(call.validate(&bytes(&response)).is_ok());
  response["result"]["goal"]["active"]=json!(true);assert!(call.validate(&bytes(&response)).is_err());
  raw["input"].as_object_mut().unwrap().remove("active");assert!(Request::parse(raw).is_err());
 }
}

#[cfg(test)]
mod definition_tests {
 use super::*;
 fn definition()->Value{json!({"name":"/projects/renamed","instructions":"Unicode: λ","locations":[],"scope_id":"scope","runtime_ref":"default-custom","model":"test-model","reasoning_effort":"low","account":"test-account"})}
 #[test]
 fn navigation_and_command_receipts_do_not_echo_the_full_definition() {
  let mut goal=definition();
  goal["id"]=json!("bound");goal["revision"]=json!(3);goal["active"]=json!(true);
  for (operation,input,reply) in [
    ("goal_list",json!({}),json!({"entries":[goal],"next_after_id":null})),
    ("goal_commands_set",json!({"expected_revision":2,"commands":[]}),json!({"goal":goal})),
    ("goal_get",json!({}),json!({"goal":goal})),
  ]{
   let mut raw=super::tests::raw();
   raw["operation"]=json!(operation);
   raw["input"]=input;
   let r=Request::parse(raw).unwrap();
   let call=Call::prepare(r.trace_id,r.operation,None,&[]).unwrap();
   let envelope=json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,"request_id":call.correlation,"result":reply});
   let value=call.validate(format!("{envelope}\n").as_bytes()).unwrap();
   let result=&value["result"];
   match operation {
    "goal_list"=>{assert_eq!(result["entries"][0]["id"],"bound");assert!(result["entries"][0].get("instructions").is_none());},
    "goal_get"=>assert_eq!(result["goal"]["instructions"],"Unicode: λ"),
    _=>{assert_eq!(result["revision"],3);assert_eq!(result["command_count"],0);assert!(result.get("goal").is_none());},
   }
  }
 }
 #[test]
 fn definition_writes_use_public_operations_and_validate_receipts(){
  for create in [true,false] {
   let mut raw=super::tests::raw();
   raw["operation"]=json!(if create {"goal_create"} else {"goal_update"});
   raw["input"]=json!({"definition":definition()});
   if !create {raw["input"]["expected_revision"]=json!(2);}
   let r=Request::parse(raw.clone()).unwrap();
   let call=Call::prepare(r.trace_id,r.operation,None,&[]).unwrap();
   assert!(call.may_write());
   let adapter:protocol::interfaces::runtime_gate::AdapterRequest=serde_json::from_slice(&call.request).unwrap();
   let request=serde_json::to_value(adapter.call.request).unwrap();
   assert_eq!(request["operation"],raw["operation"]);
   assert_eq!(request["input"]["definition"],definition());
   if !create {assert_eq!(request["input"]["expected_revision"],2);assert_eq!(request["input"]["goal"]["id"],"bound");}
   let mut goal=definition();goal["id"]=json!("bound");goal["revision"]=json!(if create {0}else{3});goal["active"]=json!(true);
   let good=json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,"request_id":call.correlation,"result":{"goal":goal}});
   let bytes=|v:&Value|format!("{v}\n").into_bytes();
   assert!(call.validate(&bytes(&good)).is_ok());
   for (field,value) in [("instructions",json!("wrong")),("revision",json!(19))] {
    let mut bad=good.clone();bad["result"]["goal"][field]=value;assert!(call.validate(&bytes(&bad)).is_err());
   }
   if !create {
    let mut bad=good.clone();bad["result"]["goal"]["id"]=json!("other");assert!(call.validate(&bytes(&bad)).is_err());
    // Name selection targets the old name; replacement can rename it.
    raw["input"]["goal"]=json!({"name":"/projects/old"});
    let r=Request::parse(raw).unwrap();let renamed=Call::prepare(r.trace_id,r.operation,None,&[]).unwrap();
    let mut receipt=good;receipt["request_id"]=json!(renamed.correlation);
    assert!(renamed.validate(&bytes(&receipt)).is_ok());
   }
  }
 }
 #[test]
 fn update_requires_guard_and_writes_reject_configuration_injection(){
  let mut raw=super::tests::raw();raw["operation"]=json!("goal_update");raw["input"]=json!({"definition":definition()});
  assert!(Request::parse(raw.clone()).is_err());
  for guard in [json!(null),json!(-1)] {raw["input"]["expected_revision"]=guard;assert!(Request::parse(raw.clone()).is_err());}
  raw["input"]["expected_revision"]=json!(0);
  for field in ["database_path","runtime_gate","current_goal"] {let mut bad=raw.clone();bad["input"][field]=json!("override");assert!(Request::parse(bad).is_err());}
  raw["config"]["goal"].as_object_mut().unwrap().remove("current_goal");assert!(Request::parse(raw.clone()).is_err());
  raw["input"]["goal"]=json!({"id":"explicit"});assert!(Request::parse(raw.clone()).is_ok());
  raw["operation"]=json!("goal_create");raw["input"]=json!({"definition":definition()});assert!(Request::parse(raw).is_ok());
 }
}

#[cfg(test)]mod resource_tests{
 use super::*;
 fn raw()->Value{
  let mut raw=super::tests::raw();raw["operation"]=json!("goal_resources_set");
  raw["input"]=json!({"goal":{"id":"selected"},"expected_revision":2,"resources":{"queue_id":"q","session_id":"new-session","cron_ids":[]}});raw
 }
 #[test]fn resources_use_explicit_selector_and_guard_and_validate_exact_receipt(){
  let raw=raw();let r=Request::parse(raw.clone()).unwrap();let p=Call::prepare(r.trace_id,r.operation,Some("id".into()),&[]).unwrap();
  assert!(p.may_write());
  let adapter:protocol::interfaces::runtime_gate::AdapterRequest=serde_json::from_slice(&p.request).unwrap();
  let request=serde_json::to_value(adapter.call.request).unwrap();
  assert_eq!(request["operation"],"goal_resources_set");assert_eq!(request["input"],raw["input"]);
  let mut goal=json!({"id":"selected","revision":3,"name":"/g","instructions":"test","locations":[],"scope_id":"s","runtime_ref":"r"});goal["resources"]=raw["input"]["resources"].clone();
  let v=json!({"protocol":"mrc-component","version":1,"trace_id":p.trace_id,"request_id":p.correlation,"result":{"goal":goal}});
  let bytes=|v:&Value|format!("{v}\n").into_bytes();
  assert!(p.validate(&bytes(&v)).is_ok());
  for field in ["revision","resources","id"]{
   let mut bad=v.clone();bad["result"]["goal"][field]=match field{"revision"=>json!(4),"id"=>json!("wrong"),_=>json!({"queue_id":"q","session_id":"old-session","cron_ids":[]})};
   assert!(p.validate(&bytes(&bad)).is_err());
  }
 }
 #[test]fn missing_guard_selector_and_configuration_injection_reject(){
  for field in ["goal","expected_revision","resources"]{let mut v=raw();v["input"].as_object_mut().unwrap().remove(field);assert!(Request::parse(v).is_err());}
  let mut v=raw();v["input"]["host_liveness"]=json!(true);assert!(Request::parse(v).is_err());
  let mut v=raw();v["input"]["expected_revision"]=json!(-1);assert!(Request::parse(v).is_err());
 }
}
