//! Explicit v1 split of a legacy runtime file. Never run during normal loading.
use crate::{profiles,runtime,tool_profiles,state::Failure};
use mrc_wire_session::{setup, submit};
use protocol::validation::Validate;
use std::{path::Path,io::Write};

pub fn split_runtime_tools(path:&Path,tool_directory:&Path,tool_name:&str)->Result<serde_json::Value,Failure>{
 use std::os::unix::fs::OpenOptionsExt;
 let invalid=||Failure::new("input_invalid",false).context("message","Invalid migration input; no profiles changed");
 if !path.is_absolute() || !tool_directory.is_absolute(){return Err(invalid());}
 submit::runtime_reference(tool_name).map_err(|_|invalid())?;
 let name=path.file_stem().and_then(|s|s.to_str()).ok_or_else(invalid)?;
 submit::runtime_reference(name).map_err(|_|invalid())?;
 let directory=path.parent().ok_or_else(invalid)?;
 if path.extension().and_then(|s|s.to_str())!=Some("json") || name=="default" || directory==tool_directory {return Err(invalid());}
 if !std::fs::symlink_metadata(path).map_err(|error|invalid().native(&error).context("path",path))?.is_file(){return Err(invalid());}
 if tool_directory.exists() && std::fs::canonicalize(tool_directory).map_err(|error|invalid().native(&error).context("path",tool_directory))?==std::fs::canonicalize(directory).map_err(|error|invalid().native(&error).context("path",directory))? {return Err(invalid());}
 let _guard=profiles::lock(directory)?;
 let original=profiles::bytes(path)?;
 let revision=profiles::revision(&original);
 let mut document=protocol::codec::decode_value(&original,setup::MAX_REQUEST).map_err(|_|invalid())?;
 let execution=document.get_mut("execution").and_then(|v|v.as_object_mut()).ok_or_else(invalid)?;
 // Missing fields are not guessed. Already migrated files must not create empty profiles.
 let tools=serde_json::json!({"tool_binaries":execution.remove("tool_binaries").ok_or_else(invalid)?,"tool_config":execution.remove("tool_config").ok_or_else(invalid)?});
 let definition:submit::ToolDefinition=serde_json::from_value(tools.clone()).map_err(|_|invalid())?;
 definition.validate().map_err(|_|invalid())?;
 if document.get("tool_profiles").is_some() || document.get("tool_directory").is_some(){return Err(invalid());}
 document["tool_profiles"]=serde_json::json!([{"name":tool_name}]);
 document["tool_directory"]=serde_json::json!(tool_directory);
 runtime::from_document(document.clone(),name,None,None)?;
 let mut encoded=serde_json::to_vec_pretty(&document).map_err(|_|invalid())?;encoded.push(b'\n');
 if encoded.len()>setup::MAX_REQUEST{return Err(invalid());}
 let backup=directory.join(format!(".before-tool-profiles-v1-{name}-{revision}.json"));
 let target=tool_directory.join(format!("{tool_name}.json"));
 if target.try_exists().map_err(|error|invalid().native(&error).context("path",&target))? {return Err(Failure::new("conflict",false).context("path",&target).context("message","Tool profile already exists; no profiles changed"));}
 let temporary=directory.join(format!(".migration-{}.tmp",uuid::Uuid::new_v4()));
 let failure=|f:Failure|f.context("runtime",path).context("tool_profile",&target).context("backup",&backup).context("message","Migration did not complete; inspect retained paths before retrying");
 let mut file=std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary).map_err(|error|invalid().native(&error).context("path",&temporary))?;
 let mut created=false;
 let result=(||->Result<(),Failure>{
  file.write_all(&encoded).and_then(|_|file.sync_all()).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
  // Exact original bytes retained, never overwritten. A retained matching backup
  // permits an explicit retry after a failure before profile publication.
  match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&backup){
   Ok(mut b)=>b.write_all(&original).and_then(|_|b.sync_all()).map_err(|error|Failure::new("output_delivery_failed",true).native(&error).context("source",concat!(file!(),":",line!())))?,
   Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>{if profiles::bytes(&backup)?!=original{return Err(Failure::new("conflict",false));}},
   Err(error)=>return Err(Failure::new("output_delivery_failed",false).native(&error).context("path",&backup)),
  }
  profiles::sync_directory(directory)?;
  if profiles::bytes(path)?!=original{return Err(Failure::new("conflict",false));}
  tool_profiles::save(tool_directory,tool_name,tools,None)?;created=true;
  if profiles::bytes(path)?!=original{return Err(Failure::new("conflict",true));}
  std::fs::rename(&temporary,path).map_err(|error|Failure::new("output_delivery_failed",true).native(&error).context("source",concat!(file!(),":",line!())))?;
  profiles::sync_directory(directory)
 })();
 if let Err(mut f)=result {
  f.uncertain|=created;
  if let Err(e)=std::fs::remove_file(&temporary){if e.kind()!=std::io::ErrorKind::NotFound{return Err(failure(Failure::new("output_delivery_failed",true).native(&e).context("path",&temporary).caused_by(f)));}}
  return Err(failure(f));
 }
 Ok(serde_json::json!({"migration":"runtime-tool-profiles","version":1,"runtime":path,"tool_profile":target,"backup":backup}))
}
