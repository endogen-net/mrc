//! Setup-owned profile reads and serialized, revision-guarded replacement.
use crate::{runtime,state::Failure};
use mrc_wire_session::{setup as api, submit};
use std::{path::{Path,PathBuf},io::{Read,Write}};
use sha2::{Digest,Sha256};
fn directory(path:PathBuf)->Result<PathBuf,Failure>{if path.is_absolute(){Ok(path)}else{Err(Failure::new("input_invalid",false).context("missing","profile directory"))}}
pub(crate) fn bytes(path:&Path)->Result<Vec<u8>,Failure>{let mut bytes=Vec::new();std::fs::File::open(path).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("path",path).context("phase","open_profile"))?.take((api::MAX_REQUEST+1) as u64).read_to_end(&mut bytes).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;if bytes.len()>api::MAX_REQUEST{return Err(Failure::new("input_limit",false));}Ok(bytes)}
pub(crate) fn revision(bytes:&[u8])->String{format!("{:x}",Sha256::digest(bytes))}
fn read(directory:&Path,name:&str,account:Option<&str>,config:&api::Config)->Result<api::Profile,Failure>{
 let bytes=bytes(&directory.join(format!("{name}.json")))?;
 let document=protocol::codec::decode_value(&bytes,api::MAX_REQUEST).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let runtime=runtime::from_document_configured(document.clone(),name,account,None,config)?;
 let metadata=runtime::profile_metadata(&document)?;
 Ok(api::Profile{name:name.into(),revision:revision(&bytes),writable:document.get("builtin").is_none(),document,runtime,metadata})
}
pub fn operate(operation:&str,input:api::Input)->Result<api::ResultData,Failure>{operate_configured(operation,input,&Default::default())}
pub fn operate_configured(operation:&str,input:api::Input,config:&api::Config)->Result<api::ResultData,Failure>{operate_bound(operation,input,config).map_err(|error|error.context("operation",operation))}
fn operate_bound(operation:&str,input:api::Input,config:&api::Config)->Result<api::ResultData,Failure>{
 match input {
  api::Input::Resolve(input)=>{
   let directory=directory(input.directory)?;
   if operation=="profile_delete" {return remove(&directory,&input.name,true);}
   if operation=="profile_auth_get" {
    let bytes=bytes(&directory.join(format!("{}.json",input.name)))?;
    let document=protocol::codec::decode_value(&bytes,api::MAX_REQUEST).map_err(|e|Failure::new("input_invalid",false).native(&e))?;
    let (endpoint,directory)=crate::runtime::auth_binding(document,&input.name,config)?;
    return Ok(api::ResultData::ProfileAuth(api::ProfileAuth{name:input.name,revision:revision(&bytes),endpoint,directory}));
   }
   let profile=read(&directory,&input.name,input.account.as_deref(),config)?;
   if operation=="resolve" {Ok(api::ResultData::Runtime(profile.runtime))}else{Ok(api::ResultData::Profile(profile))}
  },
  api::Input::List{directory:path}=>{
   let directory=directory(path)?;let mut profiles=Vec::new();
   for entry in std::fs::read_dir(directory).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))? {
    let entry=entry.map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
    if !entry.file_type().map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?.is_file(){continue;}
    let name=entry.file_name();let Some(name)=name.to_str().and_then(|n|n.strip_suffix(".json")) else{continue};
    if submit::runtime_reference(name).is_ok(){profiles.push(name.into());}
    if profiles.len()>4096{return Err(Failure::new("response_limit",false));}
   }
   profiles.sort();Ok(api::ResultData::List{profiles})
  },
  api::Input::Create{directory:path,name,document}=>{
   let directory=directory(path)?;create_configured(&directory,&name,document,config).map(api::ResultData::Profile)
  },
  api::Input::Replace{directory:path,name,expected_revision,document}=>{
   let directory=directory(path)?;
   // All Setup machine replacements cooperate on this directory lock. External
   // editors do not; the second byte comparison detects, but cannot serialize, them.
   let _guard=lock(&directory)?;
   submit::runtime_reference(&name).map_err(|e| Failure::new("input_invalid",false).native(&e))?;
   if name=="default" || document.get("builtin").is_some(){return Err(Failure::new("input_invalid",false));}
   let target=directory.join(format!("{name}.json"));
   let stored=bytes(&target)?;
   if revision(&stored)!=expected_revision{return Err(Failure::new("conflict",false));}
   if protocol::codec::decode_value(&stored,api::MAX_REQUEST).is_ok_and(|v|v.get("builtin").is_some()){
    return Err(Failure::new("input_invalid",false));
   }
   let runtime=runtime::from_document_configured(document.clone(),&name,None,None,config)?;
   let mut encoded=serde_json::to_vec_pretty(&document).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;encoded.push(b'\n');
   if encoded.len()>api::MAX_REQUEST{return Err(Failure::new("input_limit",false));}
   let candidate=api::Profile{name:name.clone(),revision:revision(&encoded),writable:true,metadata:runtime::profile_metadata(&document)?,document,runtime};
   if serde_json::to_vec(&candidate).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?.len()>api::MAX_RESPONSE-2048{return Err(Failure::new("response_limit",false));}
   let temporary=directory.join(format!(".profile-{}.tmp",uuid::Uuid::new_v4()));
   use std::os::unix::fs::OpenOptionsExt;
   let result=(||->Result<(),Failure>{
    let mut file=std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
    file.write_all(&encoded).and_then(|_|file.sync_all()).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
    if revision(&bytes(&target)?)!=expected_revision{return Err(Failure::new("conflict",false));}
    std::fs::rename(&temporary,&target).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
    std::fs::File::open(&directory).and_then(|f|f.sync_all()).map_err(|error|Failure::new("output_delivery_failed",true).native(&error).context("source",concat!(file!(),":",line!())))?;Ok(())
   })();
   if result.is_err(){
    if let Err(error)=std::fs::remove_file(&temporary){
     if error.kind()!=std::io::ErrorKind::NotFound{let mut failure=Failure::new("output_delivery_failed",true).native(&error).context("phase","remove_profile_staging").context("path",&temporary);if let Err(prior)=result{failure.prior.push(prior);}return Err(failure);}
    }
   }result?;
   Ok(api::ResultData::Profile(candidate))
  },
 }
}

pub(crate) fn lock(directory:&Path)->Result<std::fs::File,Failure>{
 let lock=std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(directory.join(".profiles.lock")).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 lock.lock().map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;Ok(lock)
}

fn now_ms()->Result<u64,Failure>{
 std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
  .ok().and_then(|d|d.as_millis().try_into().ok()).ok_or_else(||Failure::new("input_invalid",false))
}
pub(crate) fn sync_directory(directory:&Path)->Result<(),Failure>{
 std::fs::File::open(directory).and_then(|f|f.sync_all()).map_err(|error|Failure::new("output_delivery_failed",true).native(&error).context("source",concat!(file!(),":",line!())))
}
// Linux renameat2 gives atomic create-only publication and no-clobber archive moves.
// Never fall back to an overwrite-capable rename when this operation is unavailable.
pub(crate) fn move_new(source:&Path,target:&Path)->Result<(),Failure>{
 use std::os::unix::ffi::OsStrExt;
 let source=std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let target=std::ffi::CString::new(target.as_os_str().as_bytes()).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let result=unsafe{libc::renameat2(libc::AT_FDCWD,source.as_ptr(),libc::AT_FDCWD,target.as_ptr(),libc::RENAME_NOREPLACE)};
 if result==0{return Ok(());}
 let error=std::io::Error::last_os_error();
 Err(Failure::new(if error.kind()==std::io::ErrorKind::AlreadyExists{"file_exists"}else{"output_delivery_failed"},false).native(&error).context("phase","rename_noreplace").context("source_path",source.to_string_lossy()).context("target_path",target.to_string_lossy()))
}
/// Validate before create-only publication.
fn create_configured(directory:&Path,name:&str,mut document:serde_json::Value,config:&api::Config)->Result<api::Profile,Failure>{
 submit::runtime_reference(name).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 if name=="default"||document.get("builtin").is_some(){return Err(Failure::new("input_invalid",false));}
 let mut metadata=runtime::profile_metadata(&document)?;
 metadata.created_at_ms=Some(now_ms()?);
 document.as_object_mut().ok_or_else(||Failure::new("input_invalid",false))?.insert("metadata".into(),serde_json::to_value(&metadata).expect("profile metadata"));
 let runtime=runtime::from_document_configured(document.clone(),name,None,None,config)?;
 let mut encoded=serde_json::to_vec_pretty(&document).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;encoded.push(b'\n');
 if encoded.len()>api::MAX_REQUEST{return Err(Failure::new("input_limit",false));}
 let candidate=api::Profile{name:name.into(),revision:revision(&encoded),writable:true,metadata,document,runtime};
 if serde_json::to_vec(&candidate).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?.len()>api::MAX_RESPONSE-2048{return Err(Failure::new("response_limit",false));}
 publish_new(directory,&format!("{name}.json"),&encoded)?;
 Ok(candidate)
}
/// Caller supplies a validated file name, never a path from a request.
pub(crate) fn publish_new(directory:&Path,filename:&str,encoded:&[u8])->Result<(),Failure>{
 use std::os::unix::fs::OpenOptionsExt;
 let _guard=lock(directory)?;
 let target=directory.join(filename);
 let temporary=directory.join(format!(".profile-{}.tmp",uuid::Uuid::new_v4()));
 let mut file=std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 let result=(||{
  file.write_all(encoded).and_then(|_|file.sync_all()).map_err(|error|Failure::new("output_delivery_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?;
  move_new(&temporary,&target)
 })();
 if let Err(failure)=result {
  // A cleanup error must not disappear behind the primary failure.
  std::fs::remove_file(&temporary).map_err(|error|Failure::new("output_delivery_failed",true).native(&error).context("path",&temporary).context("phase","remove_profile_staging").caused_by(failure.clone()))?;
  return Err(failure);
 }
 sync_directory(directory)
}
pub(crate) fn remove(directory:&Path,name:&str,reserve_default:bool)->Result<api::ResultData,Failure>{
 if reserve_default && name=="default"{return Err(Failure::new("input_invalid",false));}
 let _guard=lock(directory)?;
 let source=directory.join(format!("{name}.json"));
 if !std::fs::symlink_metadata(&source).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?.is_file(){return Err(Failure::new("input_invalid",false));}
 // Archiving needs only the stored document, not working credentials or a valid runtime.
 let document=protocol::codec::decode_value(&bytes(&source)?,api::MAX_REQUEST).map_err(|error|Failure::new("input_invalid",false).native(&error).context("source",concat!(file!(),":",line!())))?;
 if document.get("builtin").is_some(){return Err(Failure::new("input_invalid",false));}
 let removed=directory.join("removed");
 use std::os::unix::fs::DirBuilderExt;
 match std::fs::DirBuilder::new().mode(0o700).create(&removed){
  Ok(())=>(),Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>(),
  Err(error)=>return Err(Failure::new("output_delivery_failed",false).native(&error).context("path",&removed).context("phase","create_removed_directory")),
 }
 if !std::fs::symlink_metadata(&removed).map_err(|error|Failure::new("input_read_failed",false).native(&error).context("source",concat!(file!(),":",line!())))?.is_dir(){return Err(Failure::new("input_invalid",false));}
 let removed_at_ms=now_ms()?;
 let archived_path=removed.join(format!("{name}-{removed_at_ms}-{}.json",uuid::Uuid::new_v4()));
 move_new(&source,&archived_path)?;
 sync_directory(&removed)?;sync_directory(directory)?;
 Ok(api::ResultData::Removed(api::RemovedProfile{name:name.into(),removed_at_ms,archived_path}))
}

#[cfg(test)]
mod tests {
 use super::*;
 #[test]
 fn no_clobber_move_preserves_both_files_on_collision(){
  let dir=tempfile::tempdir().unwrap();let source=dir.path().join("source");let target=dir.path().join("target");
  std::fs::write(&source,b"source").unwrap();std::fs::write(&target,b"target").unwrap();
  assert_eq!(move_new(&source,&target).unwrap_err().code.as_str(),"file_exists");
  assert_eq!(std::fs::read(source).unwrap(),b"source");assert_eq!(std::fs::read(target).unwrap(),b"target");
 }
}
