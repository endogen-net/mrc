//! Explicit operator invocation of a saved Goal command through Execute.
use crate::{client, component, failure::Failure, goals::Goals, runtime};
use mrc_wire_execute::execute as x;
use mrc_wire_session::{goal, setup, submit};
use protocol::{interfaces::invocation::Endpoint, validation::Validate};
use serde_json::{json,Value};
use std::collections::{BTreeMap,BTreeSet};

/// UI acknowledgement, not evidence that the underlying shell has launched.
pub fn starting_message(name:Option<&str>,key:Option<&str>)->String{
    match (name,key) {
        (Some(name),_)=>format!("Starting Goal command {name:?}…\n"),
        (_,Some(key))=>format!("Starting Goal command bound to {key:?}…\n"),
        _=>"Starting Goal command…\n".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::starting_message;
    #[test]
    fn starting_acknowledgement_identifies_request_without_script_output(){
        assert_eq!(starting_message(Some("package"),None),"Starting Goal command \"package\"…\n");
        assert_eq!(starting_message(None,Some("esc+1")),"Starting Goal command bound to \"esc+1\"…\n");
        assert_eq!(starting_message(None,None),"Starting Goal command…\n");
        assert_eq!(starting_message(Some("a\nb"),None),"Starting Goal command \"a\\nb\"…\n");
    }
}

/// A client address takes precedence. With one SSH hop, an endpoint local to
/// Run is on that same host. Two distinct hops need an explicit client route.
pub fn client_route(parent:&Endpoint,mut child:Endpoint)->Result<Endpoint,Failure>{
    if child.client.is_none() && let Some(connection)=&parent.ssh {
        if child.ssh.is_some(){
            return Err(Failure::new("input_invalid",false).context("reason","Configure endpoint.client for this nested SSH route"));
        }
        child.ssh=Some(connection.clone());
    }
    Ok(child)
}

pub async fn execute(goals:&Goals,goal:&goal::Goal,command:&goal::ShellCommand,
    profile:setup::Profile,setup_config:&Value,cancel:&tokio_util::sync::CancellationToken)->Result<Value,Failure> {
    let bad=||Failure::new("dependency_error",false);
    let rt=profile.runtime;
    let endpoint=client_route(&rt.run_endpoint,rt.execution.execute_endpoint)?;
    if rt.tool_profiles.len()+goal.definition.inline_tool_profiles.len()>submit::MAX_TOOL_PROFILES {
        return Err(Failure::new("input_limit",false).context("reason","Too many selected tool profiles"));
    }
    let mut defs=Vec::new();
    let mut names=BTreeSet::new();
    for reference in rt.tool_profiles {
        names.insert(reference.name.clone());
        let reply=component::call(&runtime::endpoint("mrc-setup")?,"mrc-setup",
            json!({"protocol":"mrc-component","version":1,"trace_id":client::trace(),"operation":"tool_profile_get",
                "input":{"directory":rt.tool_directory,"name":reference.name,"account":null},"config":setup_config}),
            setup::MAX_REQUEST,setup::MAX_RESPONSE,30).await?;
        let p:setup::ToolProfile=serde_json::from_value(reply).map_err(|_|bad())?;
        p.validate().map_err(|_|bad())?;
        if p.name!=reference.name || reference.expected_revision.is_some_and(|r|r!=p.revision){
            return Err(Failure::new("conflict",false).context("profile",p.name));
        }
        defs.push(p.definition);
    }
    for p in &goal.definition.inline_tool_profiles {
        if !names.insert(p.name.clone()){return Err(Failure::new("conflict",false).context("profile",&p.name));}
        defs.push(p.definition.clone());
    }
    let mut paths=Vec::new();
    let mut config=BTreeMap::new();
    for submit::ToolDefinition{tool_binaries,tool_config,..} in defs {
        for p in tool_binaries{if !paths.contains(&p){paths.push(p);}}
        for (k,v) in tool_config{
            if config.get(&k).is_some_and(|old|old!=&v){return Err(Failure::new("conflict",false).context("tool",k));}
            config.insert(k,v);
        }
    }
    if paths.is_empty(){return Err(Failure::new("not_found",false).context("reason","The selected runtime has no tool executables"));}
    let selected=goals.call(goal::Operation::GoalPathList{goal:goal::Selector::Id{id:goal.id.clone()}},client::trace()).await?;
    let locations:goal::PathsResult=serde_json::from_value(selected).map_err(|_|bad())?;
    if locations.goal_id!=goal.id{return Err(bad());}
    let workdir=locations.entries.into_iter().find(|p|p.definition.working_directory)
        .map_or_else(||"/".to_owned(),|p|p.definition.path);
    let id=client::trace().to_string();
    let budget=rt.execution.tool_timeout_seconds;
    let req=x::Request{
        trace_id:client::trace(),request_id:None,output_targets:vec![],result_delivery:Default::default(),
        tool_config:config,runtime:rt.execution.runtime,session_id:goal.resources.session_id.clone(),workdir:Some(workdir.clone()),
        operation:x::Operation::Execute{catalog:None,capture:false,paths,timeout_seconds:budget,
            calls:vec![x::Call{id:id.clone(),name:"exec".into(),
                arguments:json!({"command":command.command,"cwd":workdir,"max_output_bytes":65536})}]},
    };
    req.validate_shape().map_err(|e|Failure::new("input_invalid",false).context("reason",e.code))?;
    let output=component::call_command_cancellable(&endpoint,"mrc-execute",json!(req),
        (x::MAX_INPUT_BYTES as usize,16*1024*1024),None,cancel).await?;
    let product:x::ResultProduct=serde_json::from_value(output).map_err(|_|Failure::new("dependency_error",true))?;
    product.validate().map_err(|_|Failure::new("dependency_error",true))?;
    let x::ResultProduct::Evidence(data)=product
        else{return Err(Failure::new("dependency_error",true));};
    let batch=data.batch.ok_or_else(||Failure::new("dependency_error",true))?;
    if batch.results.len()!=1 || batch.results[0].id!=id || batch.results[0].name!="exec" {
        return Err(Failure::new("dependency_error",true));
    }
    let r=&batch.results[0];
    Ok(json!({"name":command.name,"workdir":workdir,"status":r.status,"result":r.delivery,"failure":r.failure}))
}
