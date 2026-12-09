//! Runtime and tool-profile management model arguments. Setup owns validation and storage.
use serde::Deserialize;
use schemars::JsonSchema;
use serde_json::{Value,json};
use crate::validation::{Invalid,Validate};
pub const COMPONENT:&str="mrc-tool-setup";
pub const MAX_REQUEST:usize=1_048_576;
pub const MAX_RESPONSE:usize=16_777_216;
pub const CLEANUP_SECONDS:u64=2;
pub const DELIVERY_SECONDS:u64=5;
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty{}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NameInput {pub name:String}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateInput {pub name:String,pub document:Value}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateInput {pub name:String,pub expected_revision:String,pub document:Value}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetupConfig {
 #[serde(default)] pub resources:serde_json::Map<String,Value>,
 #[serde(default)] pub environment:Option<String>,
 /// Absolute profile directory on the Setup/Gate machine.
 pub directory:std::path::PathBuf,
 /// Explicit tool-profile collection on the Setup/Gate machine; required for all tool-profile operations.
 pub tool_directory:Option<std::path::PathBuf>,
 #[serde(default)] pub builtin:Option<super::setup::BuiltinBindings>,
 /// Optional account selection required to resolve the built-in reference on read.
 pub account:Option<String>,
 /// Optional caller execution budget; omission/null means no duration limit.
 #[serde(default)] #[schemars(range(min=1))] pub timeout_seconds:Option<u64>,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub runtime_gate:super::runtime_gate::Binding,pub setup:SetupConfig}
pub struct AbsolutePath(pub String);
pub struct Request {pub trace_id:crate::TraceId,pub request_id:Option<String>,pub operation:Operation,pub output_targets:Vec<crate::output::Target>,pub result_delivery:crate::output::ResultDelivery}
pub enum Operation {Describe,Profiles{operation:String,input:super::setup::Input,config:Config}}
impl Operation {
 pub fn schema_definitions()->Vec<(&'static str,Value,Value,&'static str)>{
  let config=crate::schemas::generated::<Config>();
  vec![
   ("describe_tools",crate::schemas::generated::<Empty>(),crate::schemas::generated::<Empty>(),"Describe tools without profile access."),
   ("tool_profile_list",crate::schemas::generated::<Empty>(),config.clone(),"List saved tool-profile names in the configured collection; excludes removed/. Does not select or modify profiles."),
   ("tool_profile_get",crate::schemas::generated::<NameInput>(),config.clone(),"Read a complete tool-profile document, validated definition and revision. Does not select, execute or modify it."),
   ("tool_profile_create",crate::schemas::generated::<CreateInput>(),config.clone(),"Validate and create a complete tool profile; never overwrites or selects it."),
   ("tool_profile_replace",crate::schemas::generated::<UpdateInput>(),config.clone(),"Replace a complete tool profile using the revision from tool_profile_get. Rejects stale revisions; does not change prepared interactions."),
   ("tool_profile_delete",crate::schemas::generated::<NameInput>(),config.clone(),"Soft delete a tool profile into removed/; returns archived location. Does not change selections or prepared interactions."),
   ("runtime_profile_list",crate::schemas::generated::<Empty>(),config.clone(),"List saved runtime profile names; excludes removed/."),
   ("runtime_profile_get",crate::schemas::generated::<NameInput>(),config.clone(),"Read the complete runtime profile document and its revision."),
   ("runtime_profile_create",crate::schemas::generated::<CreateInput>(),config.clone(),"Validate and create a named runtime profile from a complete document. Never overwrites or selects it. Setup sets creation time."),
   ("runtime_profile_update",crate::schemas::generated::<UpdateInput>(),config.clone(),"Validate and replace a complete profile document using the revision returned by read. Rejects stale revisions; does not change a prepared Run."),
   ("runtime_profile_delete",crate::schemas::generated::<NameInput>(),config,"Soft delete: move the profile into the profile directory's removed/ subdirectory with a timestamp. Returns archived location. Never permanently deletes or changes selections."),
  ]
 }
}
impl Request {
 pub fn parse(raw:Value)->Result<Self,Invalid>{
  let e:crate::tools::Request=serde_json::from_value(raw).map_err(|_|Invalid("invalid Setup tool envelope"))?;e.validate()?;
  Self::parse_operation(e)
 }
 /// Parse operation/configuration only after the common envelope is validated.
 pub fn parse_operation(e:crate::tools::Request)->Result<Self,Invalid>{
  let operation=if e.operation=="describe_tools" {
   serde_json::from_value::<Empty>(e.input).map_err(|_|Invalid("invalid discovery"))?;
   serde_json::from_value::<Empty>(e.config).map_err(|_|Invalid("invalid discovery"))?;
   Operation::Describe
  }else{
   let cfg:Config=serde_json::from_value(e.config).map_err(|_|Invalid("invalid Setup tool config"))?;
   cfg.runtime_gate.validate()?;
   super::invocation::absolute(cfg.setup.directory.to_str().ok_or(Invalid("UTF-8 directory required"))?)?;
   super::runtime_gate::validate_timeout(cfg.setup.timeout_seconds)?;
   let directory=if matches!(e.operation.as_str(),"tool_profile_list"|"tool_profile_get"|"tool_profile_create"|"tool_profile_replace"|"tool_profile_delete") {
    let path=cfg.setup.tool_directory.as_ref().ok_or(Invalid("tool-profile directory is not configured"))?;
    super::invocation::absolute(path.to_str().ok_or(Invalid("UTF-8 tool directory required"))?)?;
    path.clone()
   }else{cfg.setup.directory.clone()};
   let (operation,input)=match e.operation.as_str(){
    "tool_profile_list"=>{serde_json::from_value::<Empty>(e.input).map_err(|_|Invalid("invalid tool-profile list input"))?;("tool_profile_list",super::setup::Input::List{directory})},
    "tool_profile_get"=>{let i:NameInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid tool-profile input"))?;("tool_profile_get",super::setup::Input::Resolve(super::setup::ResolveInput{directory,name:i.name,account:None}))},
    "tool_profile_create"=>{let i:CreateInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid create input"))?;("tool_profile_create",super::setup::Input::Create{directory,name:i.name,document:i.document})},
    "tool_profile_replace"=>{let i:UpdateInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid replacement input"))?;("tool_profile_replace",super::setup::Input::Replace{directory,name:i.name,expected_revision:i.expected_revision,document:i.document})},
    "tool_profile_delete"=>{let i:NameInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid delete input"))?;("tool_profile_delete",super::setup::Input::Resolve(super::setup::ResolveInput{directory,name:i.name,account:None}))},
    "runtime_profile_list"=>{serde_json::from_value::<Empty>(e.input).map_err(|_|Invalid("invalid list input"))?;("profile_list",super::setup::Input::List{directory})},
    "runtime_profile_get"|"runtime_profile_delete"=>{
     let i:NameInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid profile input"))?;
     if e.operation=="runtime_profile_get" {("profile_get",super::setup::Input::Resolve(super::setup::ResolveInput{directory,name:i.name,account:cfg.setup.account.clone()}))}
     else{("profile_delete",super::setup::Input::Resolve(super::setup::ResolveInput{directory,name:i.name,account:None}))}
    },
    "runtime_profile_create"=>{let i:CreateInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid create input"))?;("profile_create",super::setup::Input::Create{directory,name:i.name,document:i.document})},
    "runtime_profile_update"=>{let i:UpdateInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid update input"))?;("profile_replace",super::setup::Input::Replace{directory,name:i.name,expected_revision:i.expected_revision,document:i.document})},
    _=>return Err(Invalid("unknown Setup tool operation")),
   };
   // Reuse Setup's public request validation rather than maintaining parallel rules.
   let request=super::setup::Request(serde_json::from_value(json!({"protocol":"mrc-component","version":1,"trace_id":e.trace_id,"operation":operation,"input":input,"config":{}})).map_err(|_|Invalid("invalid Setup request"))?);
   request.validate()?;
   Operation::Profiles{operation:operation.into(),input:request.0.input,config:cfg}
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
 let mut schema=super::setup::response_schema();
 schema["x-mrc-operation-rejection"]=crate::schemas::generated::<RejectedResult>();
 schema
}

#[cfg(test)]
mod tests {
 use super::*;
 #[test]
 fn tool_profile_discovery_and_request_schema_share_operations(){
  let definitions=Operation::schema_definitions();
  for name in ["tool_profile_list","tool_profile_get","tool_profile_create","tool_profile_replace","tool_profile_delete"] {
   let (_,input,config,description)=definitions.iter().find(|(n,_,_,_)|*n==name).unwrap();
   assert_eq!(input["additionalProperties"],false);
   assert!(!description.is_empty());assert!(config.to_string().contains("tool_directory"));
   assert!(request_schema()["oneOf"].as_array().unwrap().iter().any(|s|s["properties"]["operation"]["const"]==name));
  }
  assert!(!definitions.iter().any(|(n,_,_,_)|n.starts_with("tool_profile_")&&!matches!(*n,"tool_profile_list"|"tool_profile_get"|"tool_profile_create"|"tool_profile_replace"|"tool_profile_delete")));
 }
}
