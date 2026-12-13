//! Git owns parsing, applicability and publication. Only the supplied patch
//! is captured. Never read or copy files from the worktree to infer effects.
use crate::{process::{self, Error, Result}, repository::{bytes,summary}};
use mrc_wire_files::tool_git::*;
use protocol::message::ErrorCode as Code;
use serde_json::{Value,json};
use sha2::{Digest,Sha256};
use std::{fs::{File,OpenOptions},io::{self,Read,Write,Seek},os::{fd::FromRawFd,
    unix::{fs::OpenOptionsExt,ffi::OsStrExt}},path::Path,process::Stdio};

fn reject(message:&str,stderr:Option<Bytes>)->Value {
    json!(OperationErrorResult{is_error:true,error:protocol::tools::OperationError{
        code:Code::InvalidRequest,message:message.into()},stderr})
}
fn io_error(e:io::Error)->Error {Error::new(Code::DependencyIoFailed).native(e,"prepare_patch")}

// The same bytes must be hashed, captured and consumed even if the named
// patch changes. Passing a seekable descriptor also avoids blocking on stdin.
fn stdin(patch:&[u8])->io::Result<Stdio>{
    // SAFETY: the name is NUL terminated. A successful call returns a fresh
    // owned descriptor which is transferred exactly once to File.
    let fd=unsafe{libc::memfd_create(c"mrc-patch".as_ptr(),libc::MFD_CLOEXEC)};
    if fd<0 {return Err(io::Error::last_os_error());}
    let mut file=unsafe{File::from_raw_fd(fd)};
    file.write_all(patch)?;
    file.rewind()?;
    Ok(file.into())
}

pub fn run(input:ApplyInput,mut cfg:Config,capture:Option<String>,stop:&dyn Fn()->bool)->Result<Value>{
    if let Some(cwd)=input.cwd {cfg.cwd=cwd;}
    let dir=Path::new(&cfg.cwd.0).canonicalize().map_err(io_error)?;
    let root=process::run(&cfg,&["rev-parse".into(),"--show-toplevel".into()],stop)?;
    if root.exit!=0 || root.stdout.strip_suffix(b"\n")!=Some(dir.as_os_str().as_bytes()){
        return Ok(reject("git_apply requires the worktree root as cwd",Some(bytes(&root.stderr))));
    }
    let file=OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK)
        .open(&input.patch_path.0).map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file(){return Ok(reject("Expected a regular patch file",None));}
    let mut patch=Vec::new();
    const MAX:u64=16*1024*1024;
    file.take(MAX+1).read_to_end(&mut patch).map_err(io_error)?;
    if patch.len() as u64>MAX {return Ok(reject("Patch exceeds 16 MiB",None));}
    let hash=format!("{:x}",Sha256::digest(&patch));
    if input.expected_sha256.is_some_and(|h|h.0!=hash){
        return Ok(reject("Patch SHA-256 differs from expected_sha256",None));
    }
    if let Some(directory)=capture {
        let path=Path::new(&directory).join("submitted.patch");
        let mut out=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).map_err(io_error)?;
        if let Err(e)=out.write_all(&patch){
            drop(out);
            let _=std::fs::remove_file(path);
            return Err(io_error(e));
        }
    }
    let apply=input.mode==ApplyMode::Apply;
    let mode=if apply {"--apply"} else {"--check"};
    let args=["apply","--numstat","-z",mode,"-"].map(String::from);
    let after_start=|mut e:Error|{
        e.uncertain |= apply && e.code!=Code::DependencySpawnFailed;
        e.facts.insert("patch_sha256".into(),json!(hash));
        e
    };
    let r=process::run_with_input(&cfg,&args,stop,stdin(&patch).map_err(io_error)?).map_err(after_start)?;
    let Data::Summary{entries}=summary(&r.stdout).map_err(after_start)? else {unreachable!()};
    let result=json!(ApplyReport{mode:input.mode,root:cfg.cwd.0,patch_sha256:hash.clone(),
        paths:entries,exit_code:r.exit,stderr:bytes(&r.stderr),effects_uncertain:apply && r.exit!=0,
        is_error:r.exit!=0});
    if serde_json::to_vec(&result).expect("Git patch result").len()>MAX_RESPONSE-1024 {
        return Err(after_start(Error::new(Code::OutputLimit)));
    }
    Ok(result)
}
