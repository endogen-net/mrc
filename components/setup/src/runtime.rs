//! User-owned runtime files, used only to construct complete submissions.
use crate::state::Failure;
use mrc_wire_session::submit::*;
use std::{path::Path,io::Read};
use mrc_wire_session::setup::ProfileMetadata;
pub fn profile_metadata(value: &serde_json::Value) -> Result<ProfileMetadata, Failure> {
 let metadata: ProfileMetadata = match value.get("metadata") {
  Some(value) => {
   let mut data=value.clone();
   if let Some(fields)=data.as_object_mut(){fields.remove("tui");fields.remove("disabled_recording");}
   serde_json::from_value(data).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?},
  None => ProfileMetadata::default(),
 };
 if metadata.description.len() > 1024 || metadata.description.chars().any(char::is_control) { return Err(Failure::new("input_invalid",false)); }
 Ok(metadata)
}
#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BuiltinReference { builtin:String, runtime_settings:String, description:String }
const DESCRIPTION:&str="This file only selects the built-in preset. It does not supply runtime settings. Adding settings here is an error. Copy the preset to a new profile to customize it.";
fn reference()->BuiltinReference {BuiltinReference{builtin:"default".into(),runtime_settings:"compiled-in".into(),description:DESCRIPTION.into()}}
/// Setup alone creates the reference; normal request loading never creates files.
pub fn load(directory:&Path,reference:&str)->Result<RuntimeDefinition,Failure>{load_selected(directory,reference,None,None)}
pub fn initialize_presets()->Result<(),Failure>{
 let paths=mrc_entry_config::ordinary().map_err(|e|Failure::new("input_invalid",false).native(&e))?.paths;
 ensure_default(&paths.runtime_profile_dir)?;
 crate::tool_profiles::ensure_default(&paths.tool_profile_dir)
}
pub fn ensure_default(directory:&Path)->Result<(),Failure>{
 use std::io::Write;
 if !directory.is_absolute(){return Err(Failure::new("input_invalid",false));}
 std::fs::create_dir_all(directory).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let mut file=match std::fs::OpenOptions::new().write(true).create_new(true).open(directory.join("default.json")){
  Ok(f)=>f,Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>return Ok(()),Err(error)=>return Err(Failure::new("input_read_failed",false).native(&error).context("directory",directory).context("phase","create_default_profile")),
 };
 let bytes=serde_json::to_vec_pretty(&reference()).expect("built-in reference");
 file.write_all(&bytes).and_then(|_|file.write_all(b"\n")).and_then(|_|file.sync_all()).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))
}
pub fn executable(name:&str)->Result<std::path::PathBuf,Failure>{
 use std::os::unix::fs::PermissionsExt;
 std::env::var_os("PATH").and_then(|paths|std::env::split_paths(&paths).map(|p|p.join(name)).find(|p|p.is_absolute()&&p.metadata().is_ok_and(|m|m.is_file()&&m.permissions().mode()&0o111!=0))).ok_or_else(||Failure::new("endpoint_spawn_failed",false))
}
/// Setup-owned starter preset. Auth and optional State are selected by the caller.
pub fn builtin(account:&str,cwd:&Path,auth:&Path)->Result<RuntimeDefinition,Failure>{
 builtin_with(account,cwd,auth,executable)
}
pub(crate) fn builtin_with(account:&str,cwd:&Path,auth:&Path,resolve:impl Fn(&str)->Result<std::path::PathBuf,Failure>)->Result<RuntimeDefinition,Failure>{
 let endpoint=|name:&str|->Result<serde_json::Value,Failure>{Ok(serde_json::json!({"command":resolve(name)?,"args":["invoke"]}))};
 let context:Option<serde_json::Value>=None;
 let runtime:RuntimeDefinition=serde_json::from_value(serde_json::json!({
  "auth_endpoint":{"command":auth,"args":["invoke"]},"account":account,"run_endpoint":endpoint("mrc-run")?,"launch_cwd":cwd,"context":context,
  "execution":{"settings":{"model":"gpt-6.1-sol","instructions":"","reasoning_effort":"low","reasoning_summary":"detailed","reasoning_context":"current_turn"},
   "turn_endpoint":endpoint("mrc-turn")?,"execute_endpoint":endpoint("mrc-execute")?,"runtime":{"gate_sockets":{}},
   "tool_call_bytes": 65536,
   "tool_interaction_window": 128,
   "tool_result_bytes": 98304,
    "assistant_message_window": 32,
    "reasoning_summary_window": 32,
    "encrypted_reasoning_window": 32,
   "request_timeout_seconds":0,"tool_timeout_seconds":0}
 })).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 runtime.validate().map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;Ok(runtime)
}
pub fn load_selected(directory:&Path,name:&str,account:Option<&str>,auth:Option<&Path>)->Result<RuntimeDefinition,Failure>{
 if !directory.is_absolute()||runtime_reference(name).is_err(){return Err(Failure::new("input_invalid",false));}
 let file=std::fs::File::open(directory.join(format!("{name}.json"))).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let mut bytes=Vec::new();file.take((MAX_REQUEST+1) as u64).read_to_end(&mut bytes).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let value=protocol::codec::decode_value(&bytes,MAX_REQUEST).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 from_document(value,name,account,auth)
}
pub fn from_document(value:serde_json::Value,name:&str,account:Option<&str>,auth:Option<&Path>)->Result<RuntimeDefinition,Failure>{
 from_document_configured(value,name,account,auth,&Default::default())
}
pub fn from_document_configured(value:serde_json::Value,name:&str,account:Option<&str>,auth:Option<&Path>,config:&mrc_wire_session::setup::Config)->Result<RuntimeDefinition,Failure>{
 let mut value=crate::resources::materialize(value,config,name,false)?;
 if name=="default"&&value.get("builtin").is_none(){return Err(Failure::new("input_invalid",false));}
 if value.get("builtin").is_some(){
  let r:BuiltinReference=serde_json::from_value(value).map_err(|_|{Failure::new("input_invalid",false)})?;
  if r.builtin!="default"||r.runtime_settings!="compiled-in"{return Err(Failure::new("input_invalid",false));}
  let account=account.ok_or_else(||Failure::new("input_invalid",false))?;
  let auth=match auth{Some(path)=>path.to_path_buf(),None=>executable("mrc-auth")?};
  return builtin(account,&std::env::current_dir().map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?,&auth);
 }
 profile_metadata(&value)?;
 if let Some(object)=value.as_object_mut(){object.remove("metadata");}
 let mut runtime:RuntimeDefinition=serde_json::from_value(value).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;runtime.validate().map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;if let Some(account)=account{runtime.account=account.into();runtime.validate().map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;}Ok(runtime)
}
#[cfg(test)]
mod builtin_tests {
 use super::*;
 #[test] fn creates_once_and_preserves_existing(){let d=tempfile::tempdir().unwrap();ensure_default(d.path()).unwrap();let p=d.path().join("default.json");let original=std::fs::read(&p).unwrap();ensure_default(d.path()).unwrap();assert_eq!(std::fs::read(&p).unwrap(),original);std::fs::write(&p,b"user content").unwrap();ensure_default(d.path()).unwrap();assert_eq!(std::fs::read(&p).unwrap(),b"user content");}
 #[test] fn rejects_settings_unknown_presets_and_missing_auth(){let d=tempfile::tempdir().unwrap();ensure_default(d.path()).unwrap();assert!(load_selected(d.path(),"default",None,None).is_err());let mut v=serde_json::to_value(reference()).unwrap();v["model"]=serde_json::json!("other");std::fs::write(d.path().join("default.json"),v.to_string()).unwrap();assert!(load_selected(d.path(),"default",Some("test"),None).is_err());v.as_object_mut().unwrap().remove("model");v["builtin"]=serde_json::json!("unknown");std::fs::write(d.path().join("default.json"),v.to_string()).unwrap();assert!(load_selected(d.path(),"default",Some("test"),None).is_err());}
}

#[cfg(test)]
mod metadata_tests {
 use super::*;
 #[test] fn metadata_is_optional_and_strict() {
  assert!(profile_metadata(&serde_json::json!({})).unwrap().created_at_ms.is_none());
  for metadata in [serde_json::json!({"description":12}), serde_json::json!({"description":"bad\nline"}), serde_json::json!({"description":"ok","created_at_ms":"today"}), serde_json::json!({"description":"ok","unknown":true})] {
   assert!(profile_metadata(&serde_json::json!({"metadata":metadata})).is_err());
  }
 }
}

/// Resolve only Auth; the built-in preset needs no account until final construction.
/// A local Auth executable can use this Setup environment's Auth resource. An SSH
/// endpoint must carry its own explicit owner path, never a caller-local fallback.
pub fn auth_binding(document:serde_json::Value,name:&str,config:&mrc_wire_session::setup::Config)->Result<(protocol::interfaces::invocation::Endpoint,String),Failure>{
 let value=crate::resources::materialize(document,config,name,false)?;
 let endpoint=if value.get("builtin").is_some(){
  let r:BuiltinReference=serde_json::from_value(value.clone()).map_err(|e|Failure::new("input_invalid",false).native(&e))?;
  if name!="default" || r.builtin!="default" || r.runtime_settings!="compiled-in"{return Err(Failure::new("input_invalid",false));}
  serde_json::from_value(serde_json::json!({"command":executable("mrc-auth")?,"args":["invoke"]})).expect("owned endpoint")
 }else{
  serde_json::from_value(value.get("auth_endpoint").cloned().ok_or_else(||Failure::new("input_invalid",false).context("missing","runtime.auth_endpoint"))?).map_err(|e|Failure::new("input_invalid",false).native(&e))?
 };
 protocol::interfaces::invocation::endpoint(&endpoint).map_err(|e|Failure::new("input_invalid",false).native(&e))?;
 let directory=value.get("auth_directory").and_then(serde_json::Value::as_str).or_else(||{
  if endpoint.ssh.is_none(){config.resources.get("auth").and_then(|v|v.get("directory")).and_then(serde_json::Value::as_str)}else{None}
 }).ok_or_else(||Failure::new("input_invalid",false).context("missing","runtime Auth resource binding"))?.to_owned();
 protocol::interfaces::invocation::absolute(&directory).map_err(|e|Failure::new("input_invalid",false).native(&e))?;
 Ok((endpoint,directory))
}

#[cfg(test)] mod auth_binding_tests {
 use super::*;use serde_json::json;
 #[test] fn destination_reference_and_explicit_directory_override_environment(){
  let config=mrc_wire_session::setup::Config{resources:json!({"auth":{"directory":"/environment/auth"}}).as_object().unwrap().clone(),..Default::default()};
  let mut doc=json!({"auth_endpoint":{"command":"/auth","args":[]},"auth_directory":{"resource":"auth.directory"}});
  assert_eq!(auth_binding(doc.clone(),"target",&config).unwrap().1,"/environment/auth");
  doc["auth_directory"]=json!("/other/auth");assert_eq!(auth_binding(doc.clone(),"target",&config).unwrap().1,"/other/auth");
  doc.as_object_mut().unwrap().remove("auth_directory");assert_eq!(auth_binding(doc.clone(),"target",&config).unwrap().1,"/environment/auth");
  doc["auth_endpoint"]["ssh"]=json!({"ssh_binary":"/usr/bin/ssh","config_file":"/ssh.conf","destination":"remote"});
  assert!(auth_binding(doc.clone(),"target",&config).is_err());
  doc["auth_directory"]=json!("/remote/auth");assert_eq!(auth_binding(doc,"target",&config).unwrap().1,"/remote/auth");
 }
 #[test] fn absent_resource_and_invalid_reference_fail_before_account_lookup(){
  let config=Default::default();
  assert!(auth_binding(json!({"auth_endpoint":{"command":"/auth","args":[]}}),"target",&config).is_err());
  assert!(auth_binding(json!({"auth_endpoint":{"command":"/auth","args":[]},"auth_directory":{"resource":"missing.directory"}}),"target",&config).is_err());
 }
}
