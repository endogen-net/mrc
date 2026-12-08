//! Adapt profile arguments to Setup's public operations through Gate.
use crate::{contract::*,output};
use protocol::validation::Validate;
use serde_json::{Value,json};
pub struct Call {
    pub gate_id:String,
 pub trace_id:protocol::TraceId,pub binary:AbsolutePath,pub request:Vec<u8>,
 pub correlation:Option<String>,pub operation:String,pub name:Option<String>,
}
impl Call {
 pub fn prepare(trace_id:protocol::TraceId,op:Operation,correlation:Option<String>,targets:&[protocol::output::Target])->Result<Self,Value>{
        let _=correlation;let correlation=Some(mrc_reporting::fresh_id());
        let gate_id=mrc_reporting::fresh_id();
  let Operation::Profiles{operation,input,config:cfg}=op else{unreachable!()};
  let input=serde_json::to_value(input).expect("Setup operation");
  let name=input.get("name").and_then(Value::as_str).map(str::to_owned);
  let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,"operation":operation,
   "input":input,"config":{"runtime_directory":cfg.setup.directory,"tool_directory":cfg.setup.tool_directory,"resources":cfg.setup.resources,"environment":cfg.setup.environment},"output_targets":targets});
  if let Some(bindings)=&cfg.setup.builtin {request["config"]["builtin"]=json!(bindings);}
  if let Some(id)=&correlation{request["request_id"]=json!(id);}
  // Gate's nested request bound is smaller than Setup's direct protocol bound.
  if serde_json::to_vec(&request).expect("Setup request").len()>protocol::interfaces::runtime_gate::COMPONENT_BYTES {
   return Err(output::failure("limit","request_limit",false));
  }
  let request=serde_json::from_value(request).expect("constructed Setup request");
  let adapter=protocol::interfaces::runtime_gate::AdapterRequest{socket_path:cfg.runtime_gate.socket_path,call:protocol::interfaces::runtime_gate::Request{
   protocol:protocol::interfaces::runtime_gate::Protocol::Gate,version:protocol::interfaces::runtime_gate::VERSION,id:gate_id.clone(),target:"setup".into(),timeout_seconds:cfg.setup.timeout_seconds,request}};
  let mut bytes=serde_json::to_vec(&adapter).expect("adapter request");
  if bytes.len()>protocol::interfaces::runtime_gate::REQUEST_BYTES{return Err(output::failure("limit","request_limit",false));}bytes.push(b'\n');
  Ok(Self { gate_id,trace_id,binary:AbsolutePath(cfg.runtime_gate.adapter_binary.to_str().expect("validated path").into()),request:bytes,correlation,operation,name})
 }
 pub fn may_write(&self)->bool{matches!(self.operation.as_str(),"profile_create"|"profile_replace"|"profile_delete"|"tool_profile_create"|"tool_profile_replace"|"tool_profile_delete")}
 pub fn validate(&self,bytes:&[u8])->Result<Value, protocol::codec::DecodeError>{
  if bytes.last()!=Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n'){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("setup product does not match required framing, correlation, operation or receipt")));}
  let product:protocol::component::Product<Value>=protocol::codec::decode_detailed(bytes,MAX_RESPONSE+1)?;
  if product.trace_id!=self.trace_id||product.request_id!=self.correlation{return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("setup product does not match required framing, correlation, operation or receipt")));}
  use protocol::interfaces::setup as api;
  match self.operation.as_str(){
   "profile_list"|"tool_profile_list"=>{
    let result:api::ResultData=serde_json::from_value(product.result.clone()).map_err(protocol::codec::DecodeError::Shape)?;
    if !matches!(result,api::ResultData::List{..}){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("setup product does not match required framing, correlation, operation or receipt")));}
    result.validate().map_err(protocol::codec::DecodeError::Validation)?;
   },
   "tool_profile_get"|"tool_profile_create"|"tool_profile_replace"=>{
    let profile:api::ToolProfile=serde_json::from_value(product.result.clone()).map_err(protocol::codec::DecodeError::Shape)?;
    profile.validate().map_err(protocol::codec::DecodeError::Validation)?;
    if Some(&profile.name)!=self.name.as_ref(){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("tool profile product name does not match request")));}
   },
   "profile_delete"|"tool_profile_delete"=>{
    let removed:api::RemovedProfile=serde_json::from_value(product.result.clone()).map_err(protocol::codec::DecodeError::Shape)?;
    removed.validate().map_err(protocol::codec::DecodeError::Validation)?;
    if Some(&removed.name)!=self.name.as_ref(){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("setup product does not match required framing, correlation, operation or receipt")));}
   },
   _=>{
    let profile:api::Profile=serde_json::from_value(product.result.clone()).map_err(protocol::codec::DecodeError::Shape)?;
    profile.validate().map_err(protocol::codec::DecodeError::Validation)?;
    if Some(&profile.name)!=self.name.as_ref(){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("setup product does not match required framing, correlation, operation or receipt")));}
   },
  }
  Ok(output::completed(product.result))
 }
    pub fn failure(&self,reports:Option<&protocol::observation::ObservedReports>,exit:Option<i32>)->Result<Option<Value>,()> {
        let reports=reports.ok_or(())?;
        let terminal=reports.terminal_for("mrc-setup",self.trace_id,self.correlation.as_deref(),exit).map_err(|_|())?;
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
 fn raw(op:&str,input:Value)->Value{json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":op,"input":input,"config":{"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},"setup":{"directory":"/profiles"}}})}
 #[test]
 fn bindings_and_public_request_are_not_model_arguments(){
  let request=Request::parse(raw("runtime_profile_get",json!({"name":"test"}))).unwrap();
  let call=Call::prepare(request.trace_id,request.operation,Some("id".into()),&[]).unwrap();
  let adapter:protocol::interfaces::runtime_gate::AdapterRequest=serde_json::from_slice(&call.request).unwrap();
  adapter.call.validate().unwrap();assert_eq!(adapter.call.target,"setup");
  let request=serde_json::to_value(adapter.call.request).unwrap();
  assert_eq!(request["operation"],"profile_get");assert_eq!(request["input"]["directory"],"/profiles");
  for key in ["directory","runtime_gate","account","timeout_seconds"] {
   let mut bad=raw("runtime_profile_get",json!({"name":"test"}));bad["input"][key]=json!("override");
   assert!(Request::parse(bad).is_err());
  }
  assert!(Request::parse(raw("runtime_profile_get",json!({"name":"../escape"}))).is_err());
  assert!(Request::parse(raw("runtime_profile_update",json!({"name":"test","document":{},"expected_revision":"stale"}))).is_err());
 }
 #[test]
 fn tool_profile_reads_use_only_explicit_collection_and_are_read_only(){
  for op in ["tool_profile_list","tool_profile_get"] {
   let input=if op.ends_with("get"){json!({"name":"test"})}else{json!({})};
   assert!(Request::parse(raw(op,input.clone())).is_err());
   let mut value=raw(op,input);value["config"]["setup"]["tool_directory"]=json!("/tools");
   value["config"]["setup"]["account"]=json!("runtime-only-account");
   let r=Request::parse(value.clone()).unwrap();
   let call=Call::prepare(r.trace_id,r.operation,None,&[]).unwrap();
   assert!(!call.may_write());
   let nested:Value=serde_json::from_slice(&call.request).unwrap();
   assert_eq!(nested["call"]["request"]["operation"],op);
   assert_eq!(nested["call"]["request"]["input"]["directory"],"/tools");
   assert!(nested["call"]["request"]["input"]["account"].is_null());
   value["config"]["setup"]["tool_directory"]=json!("relative");
   assert!(Request::parse(value).is_err());
  }
 }
 #[test]
 fn tool_profile_read_arguments_cannot_inject_paths_or_enable_mutations(){
  for op in ["tool_profile_get","tool_profile_list"] {
   for key in ["directory","tool_directory","runtime_gate","account"] {
    let mut value=raw(op,if op.ends_with("get"){json!({"name":"test"})}else{json!({})});
    value["config"]["setup"]["tool_directory"]=json!("/tools");
    value["input"][key]=json!("/injected");assert!(Request::parse(value).is_err());
   }
  }
  for op in ["tool_profile_create","tool_profile_replace","tool_profile_delete"] {
   assert!(Request::parse(raw(op,json!({"name":"test","document":{}}))).is_err());
  }
  let mut value=raw("tool_profile_get",json!({"name":"../escape"}));
  value["config"]["setup"]["tool_directory"]=json!("/tools");
  assert!(Request::parse(value).is_err());
 }
 #[test]
 fn tool_profile_receipts_preserve_document_and_reject_wrong_identity(){
  let mut value=raw("tool_profile_get",json!({"name":"test"}));
  value["config"]["setup"]["tool_directory"]=json!("/tools");
  let r=Request::parse(value).unwrap();let call=Call::prepare(r.trace_id,r.operation,None,&[]).unwrap();
  let document=json!({"tool_binaries":["/bin/example"],"tool_config":{"/bin/example":{"text":"λ original"}}});
  let mut product=json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,"request_id":call.correlation,
   "result":{"name":"test","revision":"a".repeat(64),"document":document,"definition":document}});
  let bytes=|v:&Value|{let mut b=serde_json::to_vec(v).unwrap();b.push(b'\n');b};
  let result=call.validate(&bytes(&product)).unwrap();assert_eq!(result["result"]["document"],document);
  product["result"]["name"]=json!("other");assert!(call.validate(&bytes(&product)).is_err());
  product["result"]["name"]=json!("test");product["request_id"]=json!("wrong");assert!(call.validate(&bytes(&product)).is_err());
 }
 #[test]
 fn tool_profile_mutations_use_configured_collection_and_preserve_public_contracts(){
  for (op,input) in [
   ("tool_profile_create",json!({"name":"test","document":{}})),
   ("tool_profile_replace",json!({"name":"test","document":{},"expected_revision":"a".repeat(64)})),
   ("tool_profile_delete",json!({"name":"test"})),
  ] {
   let mut value=raw(op,input);
   value["config"]["setup"]["tool_directory"]=json!("/tools");
   let r=Request::parse(value.clone()).unwrap();
   let call=Call::prepare(r.trace_id,r.operation,None,&[]).unwrap();assert!(call.may_write());
   let nested:Value=serde_json::from_slice(&call.request).unwrap();
   assert_eq!(nested["call"]["request"]["operation"],op);
   assert_eq!(nested["call"]["request"]["input"]["directory"],"/tools");
   for key in ["directory","tool_directory","runtime_gate","account"] {
    let mut bad=value.clone();bad["input"][key]=json!("/injected");assert!(Request::parse(bad).is_err());
   }
   let mut bad=value.clone();bad["input"]["name"]=json!("../escape");assert!(Request::parse(bad).is_err());
   let mut bad=value.clone();bad["config"]["setup"].as_object_mut().unwrap().remove("tool_directory");assert!(Request::parse(bad).is_err());
   if op=="tool_profile_replace" {
    let mut bad=value.clone();bad["input"]["expected_revision"]=json!("stale");assert!(Request::parse(bad).is_err());
    let mut bad=value.clone();bad["input"].as_object_mut().unwrap().remove("expected_revision");assert!(Request::parse(bad).is_err());
   }
   let result=if op=="tool_profile_delete" {json!({"name":"test","removed_at_ms":42,"archived_path":"/tools/removed/test-42.json"})}
    else {let document=json!({"tool_binaries":["/bin/example"],"tool_config":{}});json!({"name":"test","revision":"a".repeat(64),"document":document,"definition":document})};
   let mut product=json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,"request_id":call.correlation,"result":result});
   let bytes=|v:&Value|{let mut b=serde_json::to_vec(v).unwrap();b.push(b'\n');b};
   assert!(call.validate(&bytes(&product)).is_ok());
   product["result"]["name"]=json!("other");assert!(call.validate(&bytes(&product)).is_err());
   product["result"]["name"]=json!("test");product["request_id"]=json!("wrong");assert!(call.validate(&bytes(&product)).is_err());
  }
 }
 #[test]
 fn gate_nested_request_limit_rejects_before_dispatch(){
  let r=Request::parse(raw("runtime_profile_create",json!({"name":"test","document":{"padding":"x".repeat(MAX_REQUEST)}}))).unwrap();
  let failure=Call::prepare(r.trace_id,r.operation,None,&[]).err().unwrap();
  assert_eq!(failure["error"]["code"],"request_limit");assert!(failure.get("settlement").is_none());
 }
 #[test]
 fn receipt_and_error_correlation_and_uncertainty_are_preserved(){
  let r=Request::parse(raw("runtime_profile_delete",json!({"name":"test"}))).unwrap();
  let call=Call::prepare(r.trace_id,r.operation,Some("id".into()),&[]).unwrap();assert!(call.may_write());
  let good=json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,"request_id":call.correlation,"result":{"name":"test","removed_at_ms":42,"archived_path":"/profiles/removed/test-42-id.json"}});
  let bytes=|v:&Value|{let mut b=serde_json::to_vec(v).unwrap();b.push(b'\n');b};
  assert!(call.validate(&bytes(&good)).is_ok());
  let mut bad=good.clone();bad["result"]["name"]=json!("other");assert!(call.validate(&bytes(&bad)).is_err());
  let mut bad=good.clone();bad["request_id"]=json!("other");assert!(call.validate(&bytes(&bad)).is_err());
  let error=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","component":"mrc-setup","level":"error","timestamp_ms":42,"trace_id":call.trace_id,"request_id":call.correlation,"code":"output_delivery_failed","message":"Profile operation did not complete","outcome":"failed","settlement":"uncertain"});
  let descriptor=protocol::error_store::Descriptor{observer:protocol::error_store::Emitter{component:"fixture".into(),instance_id:mrc_reporting::fresh_id()},boundary_kind:protocol::error_store::BoundaryKind::MrcProcess,expected:protocol::error_store::Expected{component:Some("mrc-setup".into()),trace_id:Some(call.trace_id),request_id:call.correlation.clone(),operation:None,executable:None},source_exclusions:vec![]};
  let context=mrc_reporting::Reporter::with_writer("fixture","test",std::io::sink()).context(None,None,None);
  let mut observation=mrc_invocation::observation::Observation::begin(descriptor,mrc_invocation::observation::RetentionSelection::disabled(),context);observation.stderr_bytes(&bytes(&error));let reports=observation.finish(true,json!({"exit_code":1}));
  assert_eq!(call.failure(Some(&reports),Some(1)).unwrap().unwrap()["settlement"],"uncertain");
 }
}
