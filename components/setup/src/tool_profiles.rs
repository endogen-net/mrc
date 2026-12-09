//! Setup-owned named tool selections; no component discovery or credential work.
use crate::{profiles,state::Failure};
use mrc_wire_session::{setup as api, submit};
use protocol::validation::Validate;
use std::{path::{Path,PathBuf},io::Write};

fn validate_directory(path:&Path)->Result<(),Failure>{
 if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0){return Err(Failure::new("input_invalid",false));}Ok(())
}
pub(crate) fn directory(path:PathBuf)->Result<PathBuf,Failure>{
 if !path.as_os_str().is_empty(){validate_directory(&path)?;return Ok(path);}
 Err(Failure::new("input_invalid",false).context("missing","tool directory"))
}
fn candidate(tool_directory:&Path,name:&str,document:serde_json::Value,bytes:&[u8],bindings:Option<&api::BuiltinBindings>,config:&api::Config)->Result<api::ToolProfile,Failure>{
 let definition = if document.get("builtin").is_some() {
  let reference: BuiltinReference = serde_json::from_value(crate::resources::materialize(document.clone(),config,name,true)?).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
  if reference.builtin != DEFAULT || reference.tool_settings != "compiled-in" {return Err(Failure::new("input_invalid",false));}
  let bindings=bindings.ok_or_else(||Failure::new("input_invalid",false).context("missing","config.builtin"))?;
  builtin(tool_directory,bindings,config,&bindings.goal_database,crate::runtime::executable)?
 } else {
  if name == DEFAULT {return Err(Failure::new("input_invalid",false));}
  serde_json::from_value(crate::resources::materialize(document.clone(),config,name,true)?).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?
 };
 definition.validate().map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let profile=api::ToolProfile{name:name.into(),revision:profiles::revision(bytes),document,definition};
 if serde_json::to_vec(&profile).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?.len()>api::MAX_RESPONSE-2048{return Err(Failure::new("response_limit",false));}
 Ok(profile)
}
fn read_configured(directory:&Path,name:&str,bindings:Option<&api::BuiltinBindings>,config:&api::Config)->Result<api::ToolProfile,Failure>{
 submit::runtime_reference(name).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let bytes=profiles::bytes(&directory.join(format!("{name}.json")))?;
 let document=protocol::codec::decode_value(&bytes,api::MAX_REQUEST).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 candidate(directory,name,document,&bytes,bindings,config)
}
pub(crate) fn save(directory:&Path,name:&str,document:serde_json::Value,expected:Option<&str>)->Result<api::ToolProfile,Failure>{save_configured(directory,name,document,expected,&Default::default())}
fn save_configured(directory:&Path,name:&str,document:serde_json::Value,expected:Option<&str>,config:&api::Config)->Result<api::ToolProfile,Failure>{
 use std::os::unix::fs::{OpenOptionsExt,DirBuilderExt};
 validate_directory(directory)?;
 submit::runtime_reference(name).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 if name == DEFAULT || document.get("builtin").is_some() {return Err(Failure::new("input_invalid",false));}
 let mut encoded=serde_json::to_vec_pretty(&document).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;encoded.push(b'\n');
 if encoded.len()>api::MAX_REQUEST{return Err(Failure::new("input_limit",false));}
 let profile=candidate(directory,name,document,&encoded,None,config)?;
 // Creating a profile may create its collection; reads never do.
 if expected.is_none() && !directory.exists(){std::fs::DirBuilder::new().recursive(true).mode(0o700).create(directory).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;}
 let _guard=profiles::lock(directory)?;
 let target=directory.join(format!("{name}.json"));
 if let Some(expected)=expected {
  let original=read_configured(directory,name,None,config)?;
  if original.document.get("builtin").is_some(){return Err(Failure::new("input_invalid",false));}
  if original.revision!=expected{return Err(Failure::new("conflict",false));}
 }
 let temporary=directory.join(format!(".profile-{}.tmp",uuid::Uuid::new_v4()));
 let mut file=std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let result=(||{
  file.write_all(&encoded).and_then(|_|file.sync_all()).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
  if let Some(expected)=expected {
   if profiles::revision(&profiles::bytes(&target)?)!=expected{return Err(Failure::new("conflict",false));}
   std::fs::rename(&temporary,&target).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))
  }else{profiles::move_new(&temporary,&target)}
 })();
 if let Err(f)=result {std::fs::remove_file(&temporary).map_err(|error|Failure::new("output_delivery_failed",true).native(&error).context("path",&temporary).context("phase","remove_tool_profile_staging").caused_by(f.clone()))?;return Err(f);}
 profiles::sync_directory(directory)?;
 Ok(profile)
}
pub fn operate(operation:&str,input:api::Input)->Result<api::ResultData,Failure>{
 operate_configured(operation,input,None)
}
pub fn operate_configured(operation:&str,input:api::Input,bindings:Option<&api::BuiltinBindings>)->Result<api::ResultData,Failure>{operate_environment(operation,input,&api::Config{builtin:bindings.cloned(),..Default::default()})}
pub fn operate_environment(operation:&str,input:api::Input,config:&api::Config)->Result<api::ResultData,Failure>{
 let bindings=config.builtin.as_ref();
 match input {
  api::Input::Resolve(input)=>{
   if input.account.is_some(){return Err(Failure::new("input_invalid",false));}
   let directory=directory(input.directory)?;
   if operation=="tool_profile_delete"{if input.name==DEFAULT{return Err(Failure::new("input_invalid",false));}return profiles::remove(&directory,&input.name,false);}
   read_configured(&directory,&input.name,bindings,config).map(api::ResultData::ToolProfile)
  },
  api::Input::List{directory:path}=>{
   let directory=directory(path)?;
   match std::fs::metadata(&directory) {
    Err(e) if e.kind()==std::io::ErrorKind::NotFound=>return Ok(api::ResultData::List{profiles:vec![]}),
    Err(error)=>return Err(Failure::new("input_read_failed",false).native(&error)),
    Ok(_)=>{},
   }
   profiles::operate("profile_list",api::Input::List{directory})
  },
  api::Input::Create{directory:path,name,document}=>save_configured(&directory(path)?,&name,document,None,config).map(api::ResultData::ToolProfile),
  api::Input::Replace{directory:path,name,document,expected_revision}=>save_configured(&directory(path)?,&name,document,Some(&expected_revision),config).map(api::ResultData::ToolProfile),
 }
}

/// Like runtime/default.json, the stored file only refers to owner-defined settings.
pub const DEFAULT:&str="default-tools";
#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BuiltinReference {builtin:String,tool_settings:String,description:String}
fn reference()->BuiltinReference {
 BuiltinReference{builtin:DEFAULT.into(),tool_settings:"compiled-in".into(),description:"This file selects the internal default-tools preset. Tool settings are compiled in; copy the resolved definition to another profile to customize it.".into()}
}
pub fn ensure_default(directory:&Path)->Result<(),Failure>{
 use std::os::unix::fs::{OpenOptionsExt,DirBuilderExt};
 validate_directory(directory)?;
 std::fs::DirBuilder::new().recursive(true).mode(0o700).create(directory).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let mut file=match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(directory.join(format!("{DEFAULT}.json"))){
  Ok(f)=>f,Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>return Ok(()),Err(error)=>return Err(Failure::new("output_delivery_failed",false).native(&error)),
 };
 let mut bytes=serde_json::to_vec_pretty(&reference()).expect("built-in tool reference");bytes.push(b'\n');
 file.write_all(&bytes).and_then(|_|file.sync_all()).map_err(|error|Failure::new("output_delivery_failed",true).native(&error).context("source",concat!(file!(),":",line!())))?;
 profiles::sync_directory(directory)
}
/// Explicit suite selection, not a scan of installed executables. Runtime routes
/// and scope-specific bindings remain independent requirements; never invent them.
/// Queue is optional and needs an explicit store/scope binding, so it is not part
/// of this unconditional default set. Select it explicitly in a tool profile.
pub(crate) fn builtin(tool_directory:&Path,bindings:&api::BuiltinBindings,environment:&api::Config,scratch_base:&Path,resolve:impl Fn(&str)->Result<PathBuf,Failure>)->Result<submit::ToolDefinition,Failure>{
 let mut definition=submit::ToolDefinition::default();
 for name in ["exec","files","git","code","artifact","goal","host","broker","understanding","setup","inform","tmux"] {
  let path=resolve(&format!("mrc-tool-{name}"))?;
  let config=match name {
   "tmux"=>serde_json::json!({"tmux":{}}),
   "host"=>serde_json::json!({"host":{"host_socket_path":bindings.host}}),
   "broker"=>serde_json::json!({"broker":{"broker_socket_path":bindings.broker}}),
   "goal"=>serde_json::json!({"goal":{"database_path":bindings.goal_database}}),
   "setup"=>serde_json::json!({"setup":{"directory":bindings.runtime_directory,"tool_directory":tool_directory,"builtin":bindings,"resources":environment.resources,"environment":environment.environment}}),
   _=>serde_json::json!({}),
  };
  definition.tool_config.insert(path.to_string_lossy().into_owned(),config);
  definition.tool_binaries.push(path);
 }
 for (binary,config) in mrc_wire_scratch::scratch::bindings(scratch_base) {
  let path=resolve(binary)?;
  definition.tool_config.insert(path.to_string_lossy().into_owned(),config);
  definition.tool_binaries.push(path);
 }
 definition.validate().map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;Ok(definition)
}

#[cfg(test)]
mod tests {
 use super::*;
 #[test]
 fn default_reference_is_create_only_and_settings_are_not_copied(){
  let d=tempfile::tempdir().unwrap();let directory=d.path().join("tools");
  ensure_default(&directory).unwrap();let file=directory.join("default-tools.json");let bytes=std::fs::read(&file).unwrap();
  let value:serde_json::Value=serde_json::from_slice(&bytes).unwrap();
  assert_eq!(value["builtin"],"default-tools");assert_eq!(value["tool_settings"],"compiled-in");assert!(value.get("tool_binaries").is_none());
  ensure_default(&directory).unwrap();assert_eq!(std::fs::read(&file).unwrap(),bytes);
  std::fs::write(&file,b"existing").unwrap();ensure_default(&directory).unwrap();assert_eq!(std::fs::read(&file).unwrap(),b"existing");
 }
}
