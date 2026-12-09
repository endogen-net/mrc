//! Resolve callback connectivity before transferring ownership to Run.
//! Gate owns allocation/lifetime. Execute supplies protected per-tool bindings.
use crate::adapter::Failure;
use protocol::{interfaces::runtime_gate as gate, validation::Validate};
use mrc_wire_session::submit::RuntimeExecutionConfig;
use tokio::{io::{AsyncReadExt,AsyncBufReadExt,AsyncWriteExt,BufReader},net::UnixStream};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
async fn prepare(execution:&mut RuntimeExecutionConfig,cancel:&CancellationToken)->Result<(),Failure> {
    prepare_required(execution,cancel).await
}

/// Goal Scratch can use an auxiliary callback without changing the configured
/// model tool families. Provision required targets under their ordinary policy.
pub async fn prepare_for_goal(execution:&mut RuntimeExecutionConfig, has_goal:bool,cancel:&CancellationToken)->Result<(),Failure> {
    prepare_required(execution,cancel).await?;
    if !has_goal || execution.runtime.gate_sockets.contains_key("goal_scratch") {return Ok(());}
    let Some(mut access)=execution.gate.clone() else{return Ok(());};
    access.targets=vec!["goal_scratch".into()];
    match provision(execution,&access,cancel).await {
        Ok(socket)=>{execution.runtime.gate_sockets.insert("goal_scratch".into(),socket);}
        Err(error) if cancel.is_cancelled() || error.code=="cancelled"=>return Err(error),
        Err(_)=>{} // Run reports the unavailable automatic index on first use.
    }
    Ok(())
}

async fn prepare_required(execution:&mut RuntimeExecutionConfig,cancel:&CancellationToken)->Result<(),Failure> {
    let Some(access)=&execution.gate else{return Ok(());};
    access.validate().map_err(|error|Failure::invalid("gate_provisioning","runtime.execution.gate","Gate access configuration is invalid").native(&error))?;
    // Do not mix durable explicit paths with provisioned paths.
    if !execution.runtime.gate_sockets.is_empty(){return Err(Failure::invalid("gate_provisioning","runtime.execution.runtime.gate_sockets","Explicit Gate sockets cannot be combined with provisioned Gate access"));}
    let mut required=access.clone();
    required.targets.retain(|target| target!="goal_scratch");
    if required.targets.is_empty() {return Ok(());}
    let socket=provision(execution,&required,cancel).await?;
    execution.runtime.gate_sockets=required.targets.iter().map(|target|(target.clone(),socket.clone())).collect();
    Ok(())
}

async fn provision(execution:&RuntimeExecutionConfig,access:&gate::Access,cancel:&CancellationToken)->Result<std::path::PathBuf,Failure>{
    if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}
    let id=mrc_reporting::fresh_id();
    let request=gate::ControlRequest {
        protocol:gate::ControlProtocol::Gate,version:2,id:id.clone(),
        command:gate::ControlCommand::Ensure {
            connection:execution.execute_endpoint.ssh.clone(),targets:access.targets.clone(),
        },
    };
    let mut bytes=protocol::codec::encode(&request,gate::CONTROL_BYTES).map_err(|error|Failure::invalid("gate_provisioning","gate_request","The Gate provisioning request could not be encoded").native(&error))?;
    bytes.push(b'\n');
    let operation=async {
        let mut socket=UnixStream::connect(&access.control_socket_path).await.map_err(|error|Failure::new("dependency_error").native(&error))?;
        socket.write_all(&bytes).await.map_err(|error|Failure::uncertain("dependency_error").native(&error))?;
        let mut bytes=Vec::new();
        BufReader::new(socket).take(gate::CONTROL_BYTES as u64+1).read_until(b'\n',&mut bytes).await.map_err(|error|Failure::uncertain("dependency_error").native(&error))?;
        if bytes.last()!=Some(&b'\n'){return Err(Failure::uncertain("dependency_error"));}
        let reply:gate::ControlReply=protocol::codec::decode(&bytes,gate::CONTROL_BYTES).map_err(|error|Failure::uncertain("dependency_error").native(&error))?;
        if reply.id!=id{return Err(Failure::uncertain("dependency_error"));}
        match reply.result {
            gate::ControlResult::Ready{socket_path,..}=>Ok(socket_path),
            gate::ControlResult::Error{code,effects_uncertain}=>{
                let mut failure=if effects_uncertain{Failure::uncertain("dependency_error")}else{Failure::new("dependency_error")};
                failure.causes=reply.report_id.into_iter().collect();
                failure.details=Some(serde_json::json!({"stage":"gate_provisioning","gate_code":code}));Err(failure)
            },
            _=>Err(Failure::uncertain("dependency_error")),
        }
    };
    let socket=tokio::select!{
        _=cancel.cancelled()=>return Err(Failure::uncertain("cancelled")),
        result=tokio::time::timeout(std::time::Duration::from_secs(60),operation)=>result.map_err(|error|Failure::uncertain("dependency_error").native(&error))??,
    };
    Ok(socket)

}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn execution()->RuntimeExecutionConfig {
        serde_json::from_value::<mrc_wire_session::submit::RuntimeDefinition>(serde_json::from_str(include_str!("../../../tests/components/setup/fixtures/runtime.json")).unwrap()).unwrap().execution
    }
    #[tokio::test]
    async fn no_gate_needs_no_control_and_precancel_does_not_provision() {
        let mut e=execution();
        prepare(&mut e,&CancellationToken::new()).await.unwrap();
        e.gate=Some(gate::Access{control_socket_path:"/not-listening".into(),targets:vec!["goal".into()]});
        let cancel=CancellationToken::new();cancel.cancel();
        let failure=prepare(&mut e,&cancel).await.err().unwrap();
        assert!(!failure.uncertain);assert_eq!(failure.code,"cancelled");
    }
    #[tokio::test]
    async fn missing_auxiliary_route_never_creates_a_required_model_family() {
        let mut e=execution();
        let dir=tempfile::tempdir().unwrap();
        e.gate=Some(gate::Access{control_socket_path:dir.path().join("unavailable"),targets:vec!["goal_scratch".into()]});
        assert!(!e.tool_targets().unwrap().contains_key("goal_scratch"));
        prepare_for_goal(&mut e,true,&CancellationToken::new()).await.unwrap();
        assert!(e.runtime.gate_sockets.is_empty());
    }
    #[tokio::test]
    async fn acknowledged_path_is_nested_and_ssh_configuration_is_forwarded() {
        let d=tempfile::tempdir().unwrap();let path=d.path().join("control");
        let listener=tokio::net::UnixListener::bind(&path).unwrap();
        let connection=protocol::interfaces::ssh::Connection{ssh_binary:"/usr/bin/ssh".into(),config_file:"/ssh/config".into(),destination:"server1".into()};
        let expected=connection.clone();
        let server=tokio::spawn(async move{
            let (stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);let mut bytes=Vec::new();reader.read_until(b'\n',&mut bytes).await.unwrap();
            let request:gate::ControlRequest=protocol::codec::decode(&bytes,gate::CONTROL_BYTES).unwrap();
            assert!(matches!(&request.command,gate::ControlCommand::Ensure{connection:Some(c),targets} if c==&expected&&targets==&["goal","artifact"]));
            let reply=gate::ControlReply{report_id:None,protocol:gate::ControlProtocol::Gate,version:2,id:request.id,result:gate::ControlResult::Ready{export_id:Some("allocated".into()),socket_path:"/remote/generated/socket".into()}};
            let mut bytes=protocol::codec::encode(&reply,gate::CONTROL_BYTES).unwrap();bytes.push(b'\n');reader.get_mut().write_all(&bytes).await.unwrap();
        });
        let mut e=execution();e.execute_endpoint.ssh=Some(connection);
        e.gate=Some(gate::Access{control_socket_path:path,targets:vec!["goal".into(),"artifact".into()]});
        prepare(&mut e,&CancellationToken::new()).await.unwrap();server.await.unwrap();
        assert_eq!(e.runtime.gate_sockets["goal"],std::path::Path::new("/remote/generated/socket"));
        let prepared=serde_json::to_value(e.with_tools(Default::default())).unwrap();
        assert_eq!(prepared["runtime"]["gate_sockets"]["artifact"],"/remote/generated/socket");
        assert!(prepared.get("gate").is_none());
    }
    #[tokio::test]
    async fn rejection_lost_ack_and_wrong_correlation_never_commit_routes() {
        for mode in ["rejected","lost","wrong-id"] {
            let d=tempfile::tempdir().unwrap();let path=d.path().join("control");
            let listener=tokio::net::UnixListener::bind(&path).unwrap();
            let server=tokio::spawn(async move{
                let (stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);let mut bytes=Vec::new();reader.read_until(b'\n',&mut bytes).await.unwrap();
                let request:gate::ControlRequest=protocol::codec::decode(&bytes,gate::CONTROL_BYTES).unwrap();
                if mode=="lost"{return;}
                let response=if mode=="rejected"{json!({"type":"error","code":"unknown_target","effects_uncertain":false})}else{json!({"type":"ready","export_id":null,"socket_path":"/callback"})};
                let reply=json!({"protocol":"mrc-gate-control","version":2,"report_id":"12345678-1234-4234-8234-123456789abc","id":if mode=="wrong-id"{"different"}else{&request.id},"result":response});
                reader.get_mut().write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            });
            let mut e=execution();e.gate=Some(gate::Access{control_socket_path:path,targets:vec!["goal".into()]});
            let error=prepare(&mut e,&CancellationToken::new()).await.err().unwrap();server.await.unwrap();
            assert_eq!(error.uncertain,mode!="rejected");assert!(e.runtime.gate_sockets.is_empty());
        }
    }
}
