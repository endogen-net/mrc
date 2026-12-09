use mrc_discovery_protocol::{self as protocol, Component, Contract, Discovery};
use mrc_wire_host::{queue, queue_handoff};
use protocol::validation::Validate;
use serde_json::Value;
pub const MAX_REQUEST_BYTES:usize=queue::MAX_REQUEST;
pub type Request=protocol::component::Request<serde_json::Map<String,Value>,queue::Config>;
pub enum Work { Data(queue::SubmissionCommand), Handoff(queue_handoff::Command) }

pub fn parse(value:Value)->Result<(Request,Work),String>{
 let request:Request=serde_json::from_value(value).map_err(|e|e.to_string())?;
 request.validate().map_err(|e|e.to_string())?;
 protocol::interfaces::invocation::absolute(&request.config.database_path).map_err(|e|e.to_string())?;
 let mut input=request.input.clone();
 if input.insert("operation".into(),request.operation.clone().into()).is_some(){return Err("duplicate operation".into());}
 let input=Value::Object(input);
 let work=match serde_json::from_value::<queue::SubmissionCommand>(input.clone()){
  Ok(data)=>{data.validate().map_err(|e|e.to_string())?;Work::Data(data)},
  Err(_)=>{let cmd:queue_handoff::Command=serde_json::from_value(input).map_err(|e|e.to_string())?;
           cmd.validate().map_err(|e|e.to_string())?;Work::Handoff(cmd)}
 };
 Ok((request,work))
}
pub fn discovery()->Discovery {
 let mut request=queue::submission_requests::<queue::Config>();
 let handoff=protocol::commands::project_requests::<queue_handoff::Command,queue::Config>();
 request["oneOf"].as_array_mut().unwrap().extend(handoff["oneOf"].as_array().unwrap().iter().cloned());
 if let Some(defs)=handoff.get("$defs").and_then(Value::as_object){
  if request.get("$defs").is_none() { request["$defs"]=serde_json::json!({}); }
  request["$defs"].as_object_mut().unwrap().extend(defs.clone());
 }
 let mut response=queue::submission_response_schema();
 response["x-mrc-operation-results"].as_object_mut().unwrap().extend(
  queue_handoff::response_schema()["x-mrc-operation-results"].as_object().unwrap().clone());
 Discovery {live_interfaces:vec![],discovery_version:2,component:Component{role:Some(protocol::ComponentRole::Queue),
  id:"mrc-queue".into(),executable:"mrc-queue".into(),version:env!("CARGO_PKG_VERSION").into(),
  description:"Managed submission collections, reservations and retained handoffs".into()},
  contracts:vec![Contract {owner:Some("queue".into()),id:"mrc-component".into(),version:1,invocation:vec!["invoke".into()],
   transport:"stdin-json-line".into(),max_input_bytes:MAX_REQUEST_BYTES as u64,max_output_bytes:Some(queue::MAX_RESPONSE as u64),
   request,configuration:protocol::schemas::generated::<queue::Config>(),configuration_location:"request.config".into(),
   response:Some(response),execution:Some(crate::boundary::execution())}]}
}
