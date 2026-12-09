//! Provision the editable working profile through Setup's normal revision guards.
use crate::{Failure,profiles,tool_profiles};
use mrc_wire_session::setup::{Config,Input,ResolveInput,ResultData};
use serde_json::{Value,json};
use std::path::Path;

pub(crate) const RUNTIME:&str="default-custom";
pub(crate) const TOOL:&str="operator-terminal";
fn invalid(reason:&str)->Failure {Failure::new("input_invalid",false).context("reason",reason)}

pub(crate) fn definition(binary:&Path)->Result<Value,Failure>{
    let key=binary.to_str().ok_or_else(||invalid("expected UTF-8 tool path"))?;
    Ok(json!({"tool_binaries":[binary],"tool_config":{(key):{"operator_terminal":true}}}))
}

pub fn enable(config:&Config,binary:&Path)->Result<Value,Failure>{
    if !binary.is_absolute(){return Err(invalid("expected absolute executable path on the executor"));}
    let directory=config.runtime_directory.clone().ok_or_else(||invalid("missing environment runtime directory"))?;
    let get=Input::Resolve(ResolveInput{directory:directory.clone(),name:RUNTIME.into(),account:None});
    let ResultData::Profile(profile)=profiles::operate_configured("profile_get",get,config)? else{return Err(invalid("missing working profile"));};
    if !profile.writable{return Err(invalid("working profile is read-only"));}
    let mut doc=profile.document;
    let tools=if profile.runtime.tool_directory.as_os_str().is_empty(){
        let path=config.tool_directory.clone().ok_or_else(||invalid("missing environment tool directory"))?;
        doc["tool_directory"]=json!(&path);
        path
    } else {profile.runtime.tool_directory.clone()};
    let definition=definition(binary)?;
    let listing=tool_profiles::operate_environment("tool_profile_list",Input::List{directory:tools.clone()},config)?;
    let ResultData::List{profiles:names}=listing else{return Err(invalid("tool profile listing failed"));};
    let operation=if names.iter().any(|n|n==TOOL){
        Input::Resolve(ResolveInput{directory:tools.clone(),name:TOOL.into(),account:None})
    }else{
        Input::Create{directory:tools.clone(),name:TOOL.into(),document:definition.clone()}
    };
    let operation_name=if matches!(&operation,Input::Create{..}){"tool_profile_create"}else{"tool_profile_get"};
    let ResultData::ToolProfile(tool)=tool_profiles::operate_environment(operation_name,operation,config)? else{return Err(invalid("tool profile unavailable"));};
    // Keep an operator-selected terminal target and refuse a different existing binding.
    if tool.definition.tool_binaries.as_slice()!=[binary.to_path_buf()]
        || tool.definition.tool_config.get(binary.to_str().unwrap()).and_then(|c|c.get("operator_terminal")).and_then(Value::as_bool)!=Some(true){
        return Err(Failure::new("conflict",false).context("reason","operator-terminal already names a different tool configuration"));
    }
    let mut changed=false;
    if let Some(reference)=profile.runtime.tool_profiles.iter().find(|r|r.name==TOOL){
        if reference.expected_revision.as_ref().is_some_and(|r|r!=&tool.revision){
            return Err(Failure::new("conflict",false).context("reason","existing tool reference pins a different revision"));
        }
    }else{
        if doc.get("tool_profiles").is_none(){doc["tool_profiles"]=json!([]);}
        doc["tool_profiles"].as_array_mut().ok_or_else(||invalid("expected tool profile list"))?.push(json!({"name":TOOL}));
        changed=true;
    }
    if changed || profile.runtime.tool_directory.as_os_str().is_empty(){
        profiles::operate_configured("profile_replace",Input::Replace{directory,name:RUNTIME.into(),expected_revision:profile.revision,document:doc},config)?;
        changed=true;
    }
    Ok(json!({"runtime":RUNTIME,"tool_profile":TOOL,"enabled":true,"runtime_updated":changed}))
}
