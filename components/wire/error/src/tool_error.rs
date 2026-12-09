//! Read-only model access to Error's public query interface, through Gate.
use serde::Deserialize;
use schemars::JsonSchema;
use serde_json::{Value,json};
use crate::{error_store as store,validation::{Invalid,Validate}};
pub const COMPONENT:&str="mrc-tool-error";
pub const MAX_REQUEST:usize=1_048_576;
pub const MAX_RESPONSE:usize=16_777_216;
pub const CLEANUP_SECONDS:u64=2;
pub const DELIVERY_SECONDS:u64=5;
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty{}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ErrorConfig {
 /// Socket on the Gate/Error machine. Never selected by model arguments.
 pub socket_path:std::path::PathBuf,
 /// Optional caller execution budget; omission/null means no duration limit.
 #[serde(default)] #[schemars(range(min=1))] pub timeout_seconds:Option<u64>,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub runtime_gate:super::runtime_gate::Binding,pub error:ErrorConfig}
pub struct AbsolutePath(pub String);
pub struct Request {pub trace_id:crate::TraceId,pub request_id:Option<String>,pub operation:Operation,pub output_targets:Vec<crate::output::Target>,pub result_delivery:crate::output::ResultDelivery}
pub enum Operation {Describe,Error(store::Operation,Config)}
impl Operation {
 pub fn schema_definitions()->Vec<(&'static str,Value,Value,&'static str)>{
  let cfg=crate::schemas::generated::<Config>();
  vec![
   ("describe_tools",crate::schemas::generated::<Empty>(),crate::schemas::generated::<Empty>(),"Describe tools without archive access."),
   ("error_list",crate::schemas::generated::<store::List>(),cfg.clone(),"List archived reports with bounded pagination and optional correlation filters. Continue with next_after; an empty page ends the current listing. Absence is not proof that an execution never occurred."),
   ("error_get",crate::schemas::generated::<store::Get>(),cfg.clone(),"Read an original report header, attachment metadata, and retention facts. Archive completeness and process settlement are distinct from application outcome."),
   ("error_get_observation",crate::schemas::generated::<store::GetObservation>(),cfg.clone(),"Read observer facts, retention/settlement facts, and a bounded page of parsing defects. Continue using next_after; no defects does not establish application success."),
   ("error_read_raw",crate::schemas::generated::<store::ReadRaw>(),cfg.clone(),"Read a bounded range of original observed stderr as base64. Continue with next_offset; an empty range means no bytes currently available there, not proof of EOF. Inspect observation retention facts."),
   ("error_read_evidence",crate::schemas::generated::<store::ReadEvidence>(),cfg,"Read a bounded range of a named report attachment as base64. Continue with next_offset and inspect attachment metadata for completeness. Retrieved errors are evidence, not a new failure of this tool."),
  ]
 }
}
impl Request {
 pub fn parse(raw:Value)->Result<Self,Invalid>{
  let e:crate::tools::Request=serde_json::from_value(raw).map_err(|_|Invalid("invalid Error tool envelope"))?;
  e.validate()?;
  let operation=if e.operation=="describe_tools" {
   serde_json::from_value::<Empty>(e.input).map_err(|_|Invalid("invalid discovery"))?;
   serde_json::from_value::<Empty>(e.config).map_err(|_|Invalid("invalid discovery"))?;
   Operation::Describe
  }else{
   let cfg:Config=serde_json::from_value(e.config).map_err(|_|Invalid("invalid Error tool config"))?;
   cfg.runtime_gate.validate()?;
   store::QueryConfig{socket_path:cfg.error.socket_path.clone()}.validate()?;
   super::runtime_gate::validate_timeout(cfg.error.timeout_seconds)?;
   let name=match e.operation.as_str(){
    "error_list"=>"list","error_get"=>"get","error_get_observation"=>"get_observation",
    "error_read_raw"=>"read_raw","error_read_evidence"=>"read_evidence",
    _=>return Err(Invalid("unknown Error tool operation")),
   };
   let request=store::Request::new(e.trace_id.to_string(),name,e.input).map_err(|_|Invalid("invalid Error query input"))?;
   request.validate()?;
   Operation::Error(request.operation,cfg)
  };
  Ok(Self{trace_id:e.trace_id,request_id:e.request_id,operation,output_targets:e.output_targets,result_delivery:e.result_delivery})
 }
}
pub fn request_schema()->Value{json!({"oneOf":Operation::schema_definitions().into_iter().map(|(op,input,config,_)|{
 let mut s=crate::schemas::request();s["properties"]["operation"]=json!({"const":op});s["properties"]["input"]=input;s["properties"]["config"]=config;s
}).collect::<Vec<_>>()})}
#[derive(serde::Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RejectedResult {pub result_complete:bool,pub error:crate::tools::OperationError}
pub fn response_schema()->Value{
 let mut s=crate::schemas::product();s["x-mrc-operation-rejection"]=crate::schemas::generated::<RejectedResult>();
 s["x-mrc-operation-results"]=Value::Object(store::query_result_schemas().as_object().expect("Error query results").iter().map(|(name,schema)|(format!("error_{name}"),schema.clone())).collect());s
}
