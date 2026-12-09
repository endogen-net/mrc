//! Local provisioning control. Callback clients cannot access this listener.
use protocol::{interfaces::runtime_gate::*, interfaces::ssh, validation::Validate};
use std::{collections::BTreeMap, io, sync::Arc, time::Duration};
use tokio::{io::{AsyncReadExt, AsyncBufReadExt, AsyncWriteExt, BufReader}, net::UnixStream, sync::Mutex};
#[cfg(test)] use tokio::net::UnixListener;

struct Export {connection:ssh::Connection, socket:std::path::PathBuf, forward:crate::ssh::Forward}
#[derive(Default)]
pub struct Exports {entries:BTreeMap<String,Export>}
impl Exports {
    async fn apply(&mut self,config:&Config,command:ControlCommand,context:&mrc_reporting::Context,causes:&mut Vec<String>)->ControlResult {
        match command {
            ControlCommand::Ping{}=>ControlResult::Pong{},
            ControlCommand::Ensure{connection,targets}=>{
                if targets.iter().any(|id|!config.targets.contains_key(id)) {
                    return error("unknown_target",false);
                }
                let Some(connection)=connection else {
                    return ControlResult::Ready{export_id:None,socket_path:config.socket_path.clone()};
                };
                for (id,export) in &mut self.entries {
                    if export.connection==connection {
                        return if export.forward.acknowledged().await {
                            ControlResult::Ready{export_id:Some(id.clone()),socket_path:export.socket.clone()}
                        } else {error("export_lost",true)};
                    }
                }
                if self.entries.len()+config.exports.len()>=16{return error("export_limit",false);}
                let directory=config.control_socket_path.as_ref().expect("control listener configured").parent().expect("validated socket");
                match crate::ssh::allocated(&connection,directory,&config.socket_path,context.clone()).await {
                    Ok((allocated,forward))=>{
                        let id=allocated.control_path.file_name().expect("allocated identity").to_str().expect("generated identity").to_owned();
                        let socket=allocated.remote_socket;
                        self.entries.insert(id.clone(),Export{connection,socket:socket.clone(),forward});
                        ControlResult::Ready{export_id:Some(id),socket_path:socket}
                    },
                    // Failed SSH acknowledgement may still have created remote state.
                    Err(native)=>{if let Ok(report)=context.error("export_setup_failed","SSH export setup failed",mrc_reporting::io_facts(&native),None,false){causes.push(report.id().into());}error("export_setup_failed",true)},
                }
            },
            ControlCommand::Release{export_id}=>{
                let Some(export)=self.entries.get_mut(&export_id) else{return error("unknown_export",false);};
                if let Err(native)=export.forward.stop().await{if let Ok(report)=context.error("export_cleanup_failed","SSH export cleanup failed",mrc_reporting::io_facts(&native),None,false){causes.push(report.id().into());}return error("export_cleanup_failed",true);}
                self.entries.remove(&export_id);
                ControlResult::Released{}
            },
        }
    }
    pub async fn stop(&mut self,context:&mrc_reporting::Context)->io::Result<()> {
        let mut failure=None;
        for export in self.entries.values_mut() {
            if let Err(error)=export.forward.stop().await {
                crate::cleanup_failure(context,&mut failure,"export_cleanup_failed",error);
            }
        }
        self.entries.clear();
        match failure{Some(error)=>Err(error),None=>Ok(())}
    }
}
fn error(code:&str,effects_uncertain:bool)->ControlResult {
    ControlResult::Error{code:code.into(),effects_uncertain}
}
/// Bind only in a private directory. Never unlink an existing listener.
pub fn bind(path:&std::path::Path)->io::Result<crate::socket::Socket> {
    use std::os::unix::fs::MetadataExt;
    let parent=path.parent().ok_or_else(||io::Error::other("control parent required"))?;
    let meta=std::fs::symlink_metadata(parent)?;
    if !meta.is_dir()||meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o077!=0 {
        return Err(io::Error::other("control directory must be private and owned by this user"));
    }
    crate::socket::Socket::bind(path)
}
pub async fn client(stream:UnixStream,config:Arc<Config>,exports:Arc<Mutex<Exports>>) {
    // The separate local control socket is never forwarded with the callback socket.
    if stream.peer_cred().ok().is_none_or(|c|c.uid()!=unsafe{libc::geteuid()}){return;}
    let mut stream=BufReader::new(stream);
    let mut bytes=Vec::new();
    let read=tokio::time::timeout(Duration::from_secs(IO_SECONDS),(&mut stream).take(CONTROL_BYTES as u64+1).read_until(b'\n',&mut bytes)).await;
    if !matches!(read,Ok(Ok(_)))||bytes.last()!=Some(&b'\n')||!stream.buffer().is_empty(){return;}
    let Ok(request)=protocol::codec::decode::<ControlRequest>(&bytes,CONTROL_BYTES) else{return;};
    // Once admitted, finish ownership/cleanup even if the requester disconnects.
    // A missing acknowledgement is uncertain; clients must not automatically retry.
    let context=mrc_reporting::Reporter::new("mrc-runtime-gate",env!("CARGO_PKG_VERSION")).context(None,Some(request.id.clone()),Some("control".into()));
    let mut causes=Vec::new();
    // A ping does not wait behind SSH provisioning or inspect mutable export state.
    let result=match request.command {
        ControlCommand::Ping{}=>ControlResult::Pong{},
        command=>exports.lock().await.apply(&config,command,&context,&mut causes).await,
    };
    let report_id=if let ControlResult::Error{code,effects_uncertain}=&result {
        let Ok(mut header)=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,code,"Gate control request could not complete",serde_json::json!({"effects_uncertain":effects_uncertain}).as_object().unwrap().clone()) else{return;};
        if !causes.is_empty(){header.causes=Some(causes);}
        let Ok(report)=context.emit(header)else{return;};Some(report.id().into())
    }else{None};
    let reply=ControlReply{report_id,protocol:ControlProtocol::Gate,version:2,id:request.id,result};
    if reply.validate().is_err(){return;}
    let Ok(mut bytes)=protocol::codec::encode(&reply,CONTROL_BYTES) else{return;};bytes.push(b'\n');
    let _=tokio::time::timeout(Duration::from_secs(IO_SECONDS),stream.get_mut().write_all(&bytes)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config()->Config {serde_json::from_value(serde_json::json!({"socket_path":"/tmp/gate.sock","targets":{"goal":{"command":"/bin/true","args":[],"cwd":null}},"max_connections":2,"max_timeout_seconds":10})).unwrap()}
    #[tokio::test]
    async fn ping_is_read_only_and_does_not_wait_for_exports() {
        let path=std::env::temp_dir().join(format!("gate-control-{}",mrc_reporting::fresh_id()));
        let listener=UnixListener::bind(&path).unwrap();
        let exports=Arc::new(Mutex::new(Exports::default()));
        let guard=exports.lock().await;
        let shared=exports.clone();
        let server=tokio::spawn(async move {
            let (stream,_)=listener.accept().await.unwrap();
            client(stream,Arc::new(config()),shared).await;
        });
        tokio::time::timeout(Duration::from_secs(1),mrc_runtime_gate::ping(&path)).await.unwrap().unwrap();
        server.await.unwrap();
        assert!(guard.entries.is_empty());
        drop(guard);
        std::fs::remove_file(path).unwrap();
    }
    #[tokio::test]
    async fn local_route_and_target_rejection_do_not_provision() {
        let mut exports=Exports::default();
        assert!(matches!(exports.apply(&config(),ControlCommand::Ensure{connection:None,targets:vec!["goal".into()]},&mrc_reporting::Reporter::with_writer("mrc-runtime-gate","test",std::io::sink()).context(None,None,None),&mut Vec::new()).await,ControlResult::Ready{export_id:None,..}));
        assert!(matches!(exports.apply(&config(),ControlCommand::Ensure{connection:None,targets:vec!["missing".into()]},&mrc_reporting::Reporter::with_writer("mrc-runtime-gate","test",std::io::sink()).context(None,None,None),&mut Vec::new()).await,ControlResult::Error{effects_uncertain:false,..}));
        assert!(exports.entries.is_empty());
        assert!(matches!(exports.apply(&config(),ControlCommand::Release{export_id:"missing".into()},&mrc_reporting::Reporter::with_writer("mrc-runtime-gate","test",std::io::sink()).context(None,None,None),&mut Vec::new()).await,ControlResult::Error{effects_uncertain:false,..}));
    }
}
