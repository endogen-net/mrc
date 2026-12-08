//! Materialize stored authoring paths, never arbitrary prompt/schema/tool data.
use crate::Failure;
use protocol::interfaces::setup::Config;
use serde_json::Value;
fn failure(config:&Config,profile:&str,field:&str,resource:&str)->Failure {
 Failure::new("input_invalid",false).context("environment",config.environment.as_deref().unwrap_or("explicit"))
 .context("profile",profile).context("field",field).context("resource",resource)
 .context("reason","Expected an existing resource reference to an absolute concrete path")
}
fn leaf(value:&mut Value,config:&Config,profile:&str,field:&str)->Result<(),Failure>{
 if value.is_null(){return Ok(());}
 if let Some(text)=value.as_str(){return protocol::interfaces::invocation::absolute(text).map_err(|_|failure(config,profile,field,"literal"));}
 let Some(object)=value.as_object() else{return Err(failure(config,profile,field,""))};
 let name=object.get("resource").and_then(Value::as_str).unwrap_or("");
 if object.len()!=1 || name.is_empty(){return Err(failure(config,profile,field,name));}
 let mut parts=name.split('.');let mut found=parts.next().and_then(|p|config.resources.get(p));
 for part in parts {found=found.and_then(|v|v.get(part));}
 let text=found.and_then(Value::as_str).ok_or_else(||failure(config,profile,field,name))?;
 protocol::interfaces::invocation::absolute(text).map_err(|_|failure(config,profile,field,name))?;
 *value=Value::String(text.into());Ok(())
}
fn at(value:&mut Value,pointer:&str,config:&Config,profile:&str)->Result<(),Failure>{
 if let Some(slot)=value.pointer_mut(pointer){leaf(slot,config,profile,pointer)?;}Ok(())
}
// Endpoint argument strings and configuration objects are deliberately opaque.
fn connection(value:&mut Value,config:&Config,profile:&str,base:&str)->Result<(),Failure>{
 for field in ["ssh_binary","config_file"] {if let Some(v)=value.get_mut(field){leaf(v,config,profile,&format!("{base}/{field}"))?;}}Ok(())
}
fn endpoint(value:&mut Value,config:&Config,profile:&str,base:&str)->Result<(),Failure>{
 for field in ["command","cwd"] {if let Some(v)=value.get_mut(field){leaf(v,config,profile,&format!("{base}/{field}"))?;}}
 if let Some(ssh)=value.get_mut("ssh"){connection(ssh,config,profile,&format!("{base}/ssh"))?;}
 if let Some(client)=value.get_mut("client"){endpoint(client,config,profile,&format!("{base}/client"))?;}
 if let Some(discovery)=value.get_mut("discovery").and_then(|v|v.get_mut("endpoint")){endpoint(discovery,config,profile,&format!("{base}/discovery/endpoint"))?;}
 Ok(())
}
pub fn materialize(mut value:Value,config:&Config,profile:&str,tool:bool)->Result<Value,Failure>{
 let extensions=value.as_object_mut().and_then(|m|m.remove("resource_bindings"));
 if let Some(paths)=extensions {
  let paths=paths.as_array().ok_or_else(||failure(config,profile,"resource_bindings",""))?;
  for path in paths {
   let path=path.as_str().filter(|s|s.starts_with('/')).ok_or_else(||failure(config,profile,"resource_bindings",""))?;
   if value.pointer(path).is_none(){return Err(failure(config,profile,path,""));}
   at(&mut value,path,config,profile)?;
  }
 }
 if !tool {
  for path in ["/launch_cwd","/execution/workdir","/auth_directory","/tool_directory","/error_socket","/caller_error_socket","/recording/database_path","/context/config/state/config/database_path","/context/config/understanding/config/database_path","/context/config/understanding/config/state_database_path","/context/config/policy/config/database_path","/execution/artifact/store_root","/execution/artifact/binary","/execution/gate/control_socket_path"] {at(&mut value,path,config,profile)?;}
  for path in ["/auth_endpoint","/run_endpoint","/execution/turn_endpoint","/execution/execute_endpoint","/context/endpoint","/recording/state_endpoint","/context/config/state/endpoint","/context/config/understanding/endpoint","/context/config/policy/endpoint"] {
   if let Some(v)=value.pointer_mut(path){endpoint(v,config,profile,path)?;}
  }
  if let Some(v)=value.pointer_mut("/execution/artifact/ssh"){connection(v,config,profile,"/execution/artifact/ssh")?;}
  if let Some(locations)=value.get_mut("output_locations").and_then(Value::as_object_mut){for (name,v) in locations {connection(v,config,profile,&format!("/output_locations/{name}"))?;}}
  if let Some(sockets)=value.pointer_mut("/execution/runtime/gate_sockets").and_then(Value::as_object_mut){for (key,v) in sockets {leaf(v,config,profile,&format!("/execution/runtime/gate_sockets/{key}"))?;}}
 }else{
  for path in ["/history_reader/binary","/history_reader/database_path"] {at(&mut value,path,config,profile)?;}
  if let Some(hops)=value.pointer_mut("/history_reader/state_ssh").and_then(Value::as_array_mut){for (i,v) in hops.iter_mut().enumerate(){connection(v,config,profile,&format!("/history_reader/state_ssh/{i}"))?;}}
  if let Some(binaries)=value.get_mut("tool_binaries").and_then(Value::as_array_mut){for (i,v) in binaries.iter_mut().enumerate(){leaf(v,config,profile,&format!("/tool_binaries/{i}"))?;}}
  if let Some(configs)=value.get_mut("tool_config").and_then(Value::as_object_mut){
   for (binary,tool_config) in configs {
    // Only documented first-party owner config fields are interpreted here.
    for path in [
     "/state/database_path","/goal/database_path","/understanding/database_path","/understanding/state_database_path",
     "/flow/database_path","/artifact/store_root","/host/host_socket_path","/broker/broker_socket_path",
     "/setup/directory","/setup/tool_directory","/setup/builtin/host","/setup/builtin/broker","/setup/builtin/goal_database","/setup/builtin/runtime_directory",
     "/runtime/host_socket_path","/runtime/broker_socket_path","/runtime/runtime_directory","/runtime/goals/config/database_path",
     "/runtime/submission/auth_directory","/runtime/submission/output_broker/socket_path","/runtime/submission/setup_config/runtime_directory","/runtime/submission/setup_config/tool_directory",
     "/runtime/submission/setup_config/builtin/host","/runtime/submission/setup_config/builtin/broker","/runtime/submission/setup_config/builtin/goal_database","/runtime/submission/setup_config/builtin/runtime_directory",
     "/goal/runtime/directory","/goal/runtime/auth_directory","/goal/runtime/setup_config/runtime_directory","/goal/runtime/setup_config/tool_directory",
     "/flow/host_socket_path","/flow/broker_socket_path","/flow/runtime_directory","/error/socket_path",
    ] {if let Some(v)=tool_config.pointer_mut(path){leaf(v,config,profile,&format!("tool_config[{binary}]{path}"))?;}}
    for path in ["/runtime/submit_endpoint","/runtime/goals/endpoint","/runtime/submission/setup_endpoint","/runtime/submission/auth_endpoint","/runtime/submission/consolidate_endpoint","/goal/runtime/setup_endpoint","/goal/runtime/auth_endpoint"] {
     if let Some(v)=tool_config.pointer_mut(path){endpoint(v,config,profile,&format!("tool_config[{binary}]{path}"))?;}
    }
   }
  }
 }
 Ok(value)
}
#[cfg(test)] mod tests {
 use super::*;use serde_json::json;
 #[test] fn precise_paths_and_opaque_instructions(){
 let config=Config{resources:json!({"state":{"database_path":"/existing/state.sqlite"}}).as_object().unwrap().clone(),environment:Some("test".into()),..Default::default()};
 let raw=json!({"recording":{"database_path":{"resource":"state.database_path"}},"execution":{"settings":{"instructions":"{resource: state.database_path}","response_schema":{"resource":"missing"}}}});
 let result=materialize(raw.clone(),&config,"p",false).unwrap();assert_eq!(result["recording"]["database_path"],"/existing/state.sqlite");assert_eq!(result["execution"],raw["execution"]);
 assert!(materialize(json!({"recording":{"database_path":{"resource":"missing"}}}),&config,"p",false).is_err());
 }
}
