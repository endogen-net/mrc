//! Execution-owned temporary capture and bounded transfer. No durable store access.
use crate::contract::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
pub(crate) const MAX_SLOT: u32 = 999_999;
pub struct Scratch { path: PathBuf, cleanup_pending: bool, context:mrc_reporting::Context }
pub(crate) fn native_failure(context:&mrc_reporting::Context,code:&str,phase:&str,path:Option<&Path>,error:&std::io::Error,uncertain:bool)->Failure {
    let mut facts=mrc_reporting::io_facts(error);facts.insert("phase".into(),phase.into());
    if let Some(path)=path{facts.insert("path".into(),serde_json::json!(path));}
    let id=context.error(code,"Execution capture failed",facts,None,false).ok();
    let mut failure=if uncertain{Failure::uncertain(code)}else{Failure::new(code)};
    if let Some(id)=id{failure.details=Some(serde_json::json!({"causes":[id.id()]}));}failure
}
impl Scratch {
    pub fn new(context:mrc_reporting::Context) -> Result<Self, Failure> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|error|native_failure(&context,"evidence_capture_failed","random_capture_identity",None,&error.raw_os_error().map(std::io::Error::from_raw_os_error).unwrap_or_else(||std::io::Error::other(error.to_string())),false))?;
        let random = u128::from_le_bytes(bytes);
        let path = std::env::temp_dir().join(format!("mrc-execute-{random:032x}"));
        // Acquire ownership only after create succeeds: a collision is not ours.
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|error|native_failure(&context,"evidence_capture_failed","create_capture_directory",Some(&path),&error,false))?;
        let scratch = Self { path, cleanup_pending: true, context };
        for name in ["discovery", "tool-calls"] {
            if let Err(error)=fs::create_dir(scratch.path.join(name)) {
                let failure=native_failure(&scratch.context,"evidence_capture_failed","create_capture_subdirectory",Some(&scratch.path.join(name)),&error,false);
                return Err(scratch.finish(Err(failure)).expect_err("failed initialization"));
            }
        }
        Ok(scratch)
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    fn cleanup(&mut self) -> std::io::Result<()> {
        // One explicit attempt, not a hidden retry on Drop after a reported failure.
        self.cleanup_pending = false;
        fs::remove_dir_all(&self.path)
    }
    /// Complete required cleanup before publishing settlement. Keep execution facts
    /// even when removal fails; capture bytes may already have been transferred.
    pub fn finish(mut self, result: Result<Value, Failure>) -> Result<Value, Failure> {
        let error=match self.cleanup(){Ok(())=>return result,Err(error)=>error};
        let mut failure=native_failure(&self.context,"cleanup_failed","remove_capture",Some(&self.path),&error,true);
        match result {
            Ok(mut value) => {
                // Batch settlement includes required capture cleanup, not just
                // individual call outcomes. Preserve all per-call facts.
                if let Some(batch) = value.get_mut("batch") { batch["status"] = serde_json::json!("failed"); }
                value["failure"] = serde_json::to_value(failure).expect("owned failure");
                Ok(value)
            }
            Err(original) => {
                failure.details.get_or_insert_with(||serde_json::json!({}))["operation_failure"]=serde_json::json!(original);
                Err(failure)
            }
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if self.cleanup_pending {
            if let Err(error)=self.cleanup(){let _=native_failure(&self.context,"cleanup_failed","remove_abandoned_capture",Some(&self.path),&error,true);}
        }
    }
}
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(bytes)
}
pub(crate) fn reserve(parent: &Path,trace_id:protocol::TraceId) -> Result<PathBuf, Failure> {
    for n in 1..=MAX_SLOT {
        let path = parent.join(format!("{n:03}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(native_failure(&mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(Some(trace_id),None,None),"evidence_capture_failed","reserve_capture_slot",Some(&path),&error,false)),
        }
    }
    Err(Failure::new("evidence_capture_failed"))
}
fn exchanges(result: &Value) -> Vec<&Value> {
    let mut exchanges = Vec::new();
    if let Some(discovery) = result["discovery"]["exchanges"].as_array() {
        exchanges.extend(discovery);
    }
    if let Some(calls) = result["batch"]["results"].as_array() {
        exchanges.extend(calls.iter().map(|c| &c["exchange"]));
    }
    exchanges
}
pub async fn transfer(
    root: &Path,
    result: &Value,
    trace_id: protocol::TraceId,
    request_id: Option<String>,
) -> Result<(), Failure> {
    use std::os::unix::fs::OpenOptionsExt;
    let context=mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(Some(trace_id),request_id.clone(),None);
    let mut stdout = tokio::io::stdout();
    for exchange in exchanges(result) {
        let Some(directory) = exchange["evidence"]["directory"].as_str() else {
            continue;
        };
        let directory = Path::new(directory);
        for name in [
            "request.json",
            "protocol.stdout",
            "process.json",
            "output/stdout.bin",
            "output/stderr.bin",
            "output/submitted.patch",
        ] {
            let path = directory.join(name);
            let file = match fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)
            {
                Ok(f) => {
                    let metadata=f.metadata().map_err(|error|native_failure(&context,"evidence_capture_failed","capture_metadata",Some(&path),&error,false))?;
                    if !metadata.is_file(){return Err(native_failure(&context,"evidence_capture_failed","capture_file_type",Some(&path),&std::io::Error::new(std::io::ErrorKind::InvalidData,"capture is not a regular file"),false));}f
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(native_failure(&context,"evidence_capture_failed","open_capture_transfer",Some(&path),&error,false)),
            };
            let mut file = tokio::fs::File::from_std(file);
            let relative = path
                .strip_prefix(root)
                .expect("owned exchange path")
                .to_str()
                .expect("owned ASCII path");
            let mut offset = 0;
            let mut buf = vec![0; mrc_wire_execute::execute::CAPTURE_CHUNK_BYTES];
            loop {
                let n = file
                    .read(&mut buf)
                    .await
                    .map_err(|error|native_failure(&context,"evidence_capture_failed","read_capture_transfer",Some(&path),&error,false))?;
                let frame = CaptureFrame {
                    protocol: "mrc-execute-capture".into(),
                    version: 1,
                    trace_id,
                    request_id: request_id.clone(),
                    path: relative.into(),
                    offset,
                    data: STANDARD.encode(&buf[..n]),
                    eof: n == 0,
                };
                let mut bytes = serde_json::to_vec(&frame).expect("owned frame");
                bytes.push(b'\n');
                stdout
                    .write_all(&bytes)
                    .await
                    .map_err(|error|native_failure(&context,"output_delivery_failed","write_capture_transfer",Some(&path),&error,false))?;
                offset += n as u64;
                if n == 0 {
                    break;
                }
            }
        }
    }
    stdout
        .flush()
        .await
        .map_err(|error|native_failure(&context,"output_delivery_failed","flush_capture_transfer",None,&error,false))
}
/// Paths describe this invocation's capture, not a producer-host location consumers can open.
pub fn relative_evidence(result: &mut Value, root: &Path) {
    fn convert(value: &mut Value, root: &Path) {
        if let Some(e) = value.get_mut("evidence").and_then(Value::as_object_mut) {
            for name in ["directory", "request", "stdout", "stderr", "metadata"] {
                if let Some(path) = e.get(name).and_then(Value::as_str) {
                    e.insert(
                        name.into(),
                        serde_json::json!(Path::new(path).strip_prefix(root).expect("owned path")),
                    );
                }
            }
        }
    }
    if let Some(es) = result
        .get_mut("discovery")
        .and_then(|v| v.get_mut("exchanges"))
        .and_then(Value::as_array_mut)
    {
        for e in es {
            convert(e, root);
        }
    }
    if let Some(cs) = result
        .get_mut("batch")
        .and_then(|v| v.get_mut("results"))
        .and_then(Value::as_array_mut)
    {
        for c in cs {
            convert(&mut c["exchange"], root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn explicit_cleanup_removes_capture_before_success() {
        let scratch=Scratch::new(mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(None,None,None)).unwrap();
        let path=scratch.path().to_owned();
        let result=json!({"batch":{"results":[]}});
        assert_eq!(scratch.finish(Ok(result.clone())).unwrap(),result);
        assert!(!path.exists());
    }

    fn failed_cleanup() -> (tempfile::TempDir,Scratch) {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("capture");
        // remove_dir_all must reject a non-directory, even when tests run as root.
        fs::write(&path,b"fixture").unwrap();
        (dir,Scratch {path,cleanup_pending:true,context:mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(None,None,None)})
    }
    #[test]
    fn cleanup_failure_preserves_execution_facts_and_reports_uncertainty() {
        let (_dir,scratch)=failed_cleanup();
        let result=scratch.finish(Ok(json!({"batch":{"results":[{"id":"call"}]}}))).unwrap();
        assert_eq!(result["batch"]["results"][0]["id"],"call");
        assert_eq!(result["failure"]["code"],"cleanup_failed");
        assert_eq!(result["failure"]["effects_uncertain"],true);
        let response=crate::output::Response::from_operation(Ok(result),None,
            "12345678-1234-4234-8234-123456789abc".parse().unwrap());
        assert_eq!(response.status,"failed");
        assert_eq!(response.settlement,Some("uncertain"));
        let (_dir,scratch)=failed_cleanup();
        let result=scratch.finish(Ok(json!({"batch":{"status":"completed","results":[],"failure":null}}))).unwrap();
        let mut response=crate::output::Response::from_operation(Ok(result),None,
            "12345678-1234-4234-8234-123456789abc".parse().unwrap());
        let encoded=crate::output::encode(&mut response,true).unwrap();
        protocol::codec::decode::<mrc_wire_execute::execute::Product>(&encoded,
            crate::output::MAX_RESPONSE_BYTES+1).unwrap();
    }
    #[test]
    fn cleanup_failure_does_not_erase_the_original_error() {
        let (_dir,scratch)=failed_cleanup();
        let error=scratch.finish(Err(Failure::new("output_delivery_failed"))).unwrap_err();
        assert_eq!(error.code,"cleanup_failed");
        assert_eq!(error.details.unwrap()["operation_failure"]["code"],"output_delivery_failed");
        assert!(error.effects_uncertain);
    }
}
