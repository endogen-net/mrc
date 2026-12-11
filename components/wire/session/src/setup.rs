//! Profile resolution contract; filesystem access and presets belong to Setup.
use crate::validation::{Invalid, Validate};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
fn default_directory(path: &std::path::Path) -> bool { path.as_os_str().is_empty() }
pub const COMPONENT: &str = "mrc-setup";
pub const MAX_REQUEST: usize = 20*1024*1024;
pub const MAX_RESPONSE: usize = 20*1024*1024;
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolveInput {
 #[serde(default,skip_serializing_if="default_directory")]
 pub directory: PathBuf,
 #[schemars(schema_with="super::submit::runtime_reference_schema")]
 pub name: String,
 pub account: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
 #[serde(default,skip_serializing_if="serde_json::Map::is_empty")] pub resources:serde_json::Map<String,serde_json::Value>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub environment:Option<String>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub runtime_directory:Option<PathBuf>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub tool_directory:Option<PathBuf>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub builtin:Option<BuiltinBindings>,
}
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuiltinBindings {
 pub host:PathBuf, pub broker:PathBuf, pub goal_database:PathBuf, pub runtime_directory:PathBuf,
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Request(pub crate::component::Request<Input, Config>);
impl Validate for ResolveInput {
 fn validate(&self)->Result<(),Invalid> {
  if (!self.directory.as_os_str().is_empty() && !self.directory.is_absolute()) || self.directory.as_os_str().as_encoded_bytes().contains(&0) { return Err(Invalid("profile directory must be absolute")); }
  super::submit::runtime_reference(&self.name)?;
  if self.account.as_ref().is_some_and(|a|a.is_empty()||a.len()>256||a.contains('\0')) { return Err(Invalid("invalid account")); }
  Ok(())
 }
}
impl Validate for Config {
 fn validate(&self)->Result<(),Invalid> {
  for p in self.runtime_directory.iter().chain(self.tool_directory.iter()) {super::invocation::absolute(p.to_str().ok_or(Invalid("invalid directory"))?)?;}
  if let Some(b)=&self.builtin {
   super::runtime_gate::socket(&b.host)?;super::runtime_gate::socket(&b.broker)?;
   for p in [&b.goal_database,&b.runtime_directory]{super::invocation::absolute(p.to_str().ok_or(Invalid("invalid binding"))?)?;}
  }
  Ok(())
 }
}
impl Validate for Request {
 fn validate(&self)->Result<(),Invalid> {
  self.0.validate()?;
  match (&*self.0.operation, &self.0.input) {
   ("resolve", Input::Resolve(input)) => input.validate()?,
   ("profile_get"|"profile_auth_get"|"tool_profile_get", Input::Resolve(input)) => input.validate()?,
   ("profile_list"|"tool_profile_list", Input::List { directory }) => directory_valid(directory)?,
   ("profile_create"|"tool_profile_create", Input::Create { directory,name,document }) => {
    directory_valid(directory)?; super::submit::runtime_reference(name)?;
    if !document.is_object() {return Err(Invalid("invalid profile document"));}
   },
   ("profile_delete"|"tool_profile_delete", Input::Resolve(input)) => input.validate()?,
   ("profile_replace"|"tool_profile_replace", Input::Replace { directory,name,expected_revision,document }) => {
    directory_valid(directory)?; super::submit::runtime_reference(name)?;
    if expected_revision.len()!=64 || !expected_revision.bytes().all(|b| b.is_ascii_hexdigit()) || !document.is_object() {return Err(Invalid("invalid profile replacement"));}
   },
   _ => return Err(Invalid("operation/input mismatch")),
  };
  self.0.config.validate()?;
  
  Ok(())
 }
}
pub fn request_schema()->serde_json::Value {
 let mut variants=Vec::new();
 for (operations, shape) in [
    (&["resolve","profile_get","profile_auth_get","profile_delete","tool_profile_get","tool_profile_delete"][..], "resolve"),
    (&["profile_list","tool_profile_list"][..], "list"),
    (&["profile_create","tool_profile_create"][..], "create"),
    (&["profile_replace","tool_profile_replace"][..], "replace"),
 ] {
    let mut request=crate::schemas::generated::<Request>();
    let input=if shape=="resolve" {
        crate::schemas::generated::<ResolveInput>()
    } else {
        let key=match shape {"list"=>"directory","create"=>"document",_=>"expected_revision"};
        let fields=crate::schemas::generated::<Input>();
        fields["anyOf"].as_array().expect("untagged profile inputs").iter()
          .find(|variant| {
             let required=variant["required"].as_array();
             required.is_some_and(|r|r.iter().any(|v|v==key) &&
                (shape!="list" || r.len()==1) && (shape!="create" || !r.iter().any(|v|v=="expected_revision")))
          }).expect("profile input schema").clone()
    };
    request["properties"]["input"]=input;
    for operation in operations {
        request["properties"]["operation"]=serde_json::json!({"const": operation});
        variants.push(request.clone());
    }
 }
 serde_json::json!({"oneOf":variants})
}
pub fn response_schema()->serde_json::Value { crate::schemas::generated::<crate::component::Product<ResultData>>() }

pub fn configuration_schema()->serde_json::Value { serde_json::to_value(schemars::schema_for!(Config)).expect("Setup configuration schema") }

fn directory_valid(path:&std::path::Path)->Result<(),Invalid> {
 if (!path.as_os_str().is_empty() && !path.is_absolute()) || path.as_os_str().as_encoded_bytes().contains(&0) {return Err(Invalid("invalid profile directory"));} Ok(())
}
#[derive(Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(untagged,deny_unknown_fields)]
pub enum Input {
 Create { directory:PathBuf,name:String,document:serde_json::Value },
 Replace { directory:PathBuf,name:String,expected_revision:String,document:serde_json::Value },
 List { directory:PathBuf },
 Resolve(ResolveInput),
}
// Resolve and get share a structurally identical selection. Operation determines ownership.
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Profile {pub name:String,pub revision:String,pub writable:bool,pub document:serde_json::Value,pub runtime:super::submit::RuntimeDefinition,pub metadata:ProfileMetadata}
/// Account-independent destination Auth selection, pinned to the saved profile bytes.
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileAuth {
 pub name:String, pub revision:String,
 pub endpoint:super::invocation::Endpoint, pub directory:String,
}
impl Validate for ProfileAuth {fn validate(&self)->Result<(),Invalid>{
 super::submit::runtime_reference(&self.name)?;
 if self.revision.len()!=64 || !self.revision.bytes().all(|b|b.is_ascii_hexdigit()){return Err(Invalid("invalid profile revision"));}
 super::invocation::endpoint(&self.endpoint)?;super::invocation::absolute(&self.directory)
}}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(untagged)]
pub enum ResultData { ProfileAuth(ProfileAuth), Profile(Profile), ToolProfile(ToolProfile), Removed(RemovedProfile), List { profiles:Vec<String> }, Runtime(super::submit::RuntimeDefinition) }
impl Validate for Profile {fn validate(&self)->Result<(),Invalid>{super::submit::runtime_reference(&self.name)?;if self.revision.len()!=64 || !self.document.is_object(){return Err(Invalid("invalid profile product"));}self.runtime.validate()}}
impl Validate for ResultData {fn validate(&self)->Result<(),Invalid>{match self {Self::ProfileAuth(p)=>p.validate(),Self::Profile(p)=>p.validate(),Self::ToolProfile(p)=>p.validate(),Self::Runtime(r)=>r.validate(),Self::Removed(r)=>r.validate(),Self::List{profiles}=>{for p in profiles{super::submit::runtime_reference(p)?;}Ok(())}}}}
/// Setup-owned profile metadata; never included in component requests.
#[derive(Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileMetadata {
 pub description: String,
 #[serde(default, skip_serializing_if="Option::is_none")]
 pub created_at_ms: Option<u64>,
}

/// Receipt for a profile moved out of the active collection. Paths are local to Setup.
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemovedProfile {
 pub name:String,
 pub removed_at_ms:u64,
 pub archived_path:PathBuf,
}
impl Validate for RemovedProfile {
 fn validate(&self)->Result<(),Invalid>{
  super::submit::runtime_reference(&self.name)?;
  if !self.archived_path.is_absolute() || self.archived_path.parent().and_then(|p|p.file_name()).and_then(|s|s.to_str())!=Some("removed") {
   return Err(Invalid("invalid removed profile receipt"));
  }
  Ok(())
 }
}

#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolProfile {pub name:String,pub revision:String,pub document:serde_json::Value,pub definition:super::submit::ToolDefinition}
impl Validate for ToolProfile {fn validate(&self)->Result<(),Invalid>{
 super::submit::runtime_reference(&self.name)?;
 if self.revision.len()!=64 || !self.revision.bytes().all(|b|b.is_ascii_hexdigit()) || !self.document.is_object(){return Err(Invalid("invalid tool profile"));}
 self.definition.validate()
}}
