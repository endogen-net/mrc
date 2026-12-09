//! Model-facing adapter: only Execute's invocation helper may cross Gate.
use mrc_wire_automation::cron::*;
use protocol::{interfaces::runtime_gate as gate, validation::Validate};
use crate::{native,client::Failure};
use std::{io,process::Stdio,time::Duration};
use tokio::io::{AsyncReadExt,AsyncWriteExt};
use base64::Engine;

pub(crate) async fn invoke(request:&protocol::tools::Request,config:ToolConfig,command:&Command)->Result<Reply,Failure> {
    let writes=command.is_write();
    let id=uuid::Uuid::new_v4().to_string();
    let mut inner=serde_json::json!({"protocol":"mrc-component","version":1,"trace_id":request.trace_id,
        "operation":"cron_manage","input":command,"config":config.cron,"output_targets":request.output_targets});
    if let Some(id)=&request.request_id {inner["request_id"]=id.clone().into();}
    let adapter=gate::AdapterRequest{socket_path:config.runtime_gate.socket_path,call:gate::Request{
        protocol:gate::Protocol::Gate,version:gate::VERSION,id:id.clone(),target:"cron".into(),timeout_seconds:None,
        request:serde_json::from_value(inner).expect("constructed request"),
    }};
    adapter.validate().map_err(|e|Failure{report_id:None,error:native(e),effects_uncertain:false})?;
    let mut bytes=protocol::codec::encode(&adapter,gate::REQUEST_BYTES).map_err(|e|Failure{report_id:None,error:native(e),effects_uncertain:false})?;bytes.push(b'\n');
    let expected=protocol::error_store::Expected{component:Some("mrc-runtime-invoke".into()),trace_id:Some(request.trace_id),request_id:Some(id.clone()),operation:Some("invoke".into()),executable:Some(config.runtime_gate.adapter_binary.display().to_string())};
    let mut observation=mrc_invocation::observation::for_request("mrc-cron",env!("CARGO_PKG_VERSION"),expected,false).map_err(|e|Failure{report_id:None,error:e,effects_uncertain:false})?;
    let mut terminate=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|e|Failure{report_id:None,error:e,effects_uncertain:false})?;
    let mut interrupt=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).map_err(|e|Failure{report_id:None,error:e,effects_uncertain:false})?;
    let mut child=match tokio::process::Command::new(&config.runtime_gate.adapter_binary).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).kill_on_drop(true).spawn(){
        Ok(child)=>child,Err(error)=>{
            let _=observation.native_failure("dependency_spawn_failed","Cron Gate adapter could not start",&error,Default::default());
            observation.finish(true,serde_json::json!({"started":false}));return Err(Failure{report_id:None,error,effects_uncertain:false});
        },
    };
    let pid=child.id().expect("spawned PID");
    let mut stdin=child.stdin.take().expect("piped stdin");
    let mut stdout=child.stdout.take().expect("piped stdout").take((gate::REPLY_BYTES+2) as u64);
    let mut stderr=child.stderr.take().expect("piped stderr");
    let mut output=Vec::new();let mut stderr_eof=false;
    let work=async {
        let write=async move{stdin.write_all(&bytes).await?;stdin.shutdown().await?;drop(stdin);Ok::<_,io::Error>(())};
        let read=async{stdout.read_to_end(&mut output).await?;if output.len()>gate::REPLY_BYTES+1{return Err(io::Error::other("Gate reply exceeded bound"));}Ok::<_,io::Error>(())};
        let errors=async{let mut buffer=[0;8192];loop{let n=stderr.read(&mut buffer).await?;if n==0{stderr_eof=true;break;}observation.stderr_bytes(&buffer[..n]);}Ok::<_,io::Error>(())};
        // Do not reap until pipe exchange completes. An unreaped PID cannot be
        // reused while timeout/cancellation may still need to signal its group.
        let(_,(),())=tokio::try_join!(write,read,errors)?;child.wait().await
    };
    let exchange=tokio::select!{
        result=work=>result,
        _=terminate.recv()=>Err(io::Error::other("Cron tool cancelled; effects may remain")),
        _=interrupt.recv()=>Err(io::Error::other("Cron tool cancelled; effects may remain")),
    };
    // Reap before returning even after timeout/cancellation. No detached workers.
    let status=match exchange {
        Ok(status)=>Ok(status),
        Err(error)=>{
            let _=observation.native_failure("dependency_io_failed","Cron Gate exchange failed",&error,Default::default());
            observation.mark_abnormal();
            if unsafe{libc::kill(-(pid as i32),libc::SIGKILL)}<0 {
                let cleanup=io::Error::last_os_error();
                if cleanup.raw_os_error()!=Some(libc::ESRCH){let _=observation.native_failure("dependency_cleanup_uncertain","Cron adapter group cleanup failed",&cleanup,Default::default());}
            }
            let reaped=tokio::time::timeout(Duration::from_secs(3),child.wait()).await;
            if !matches!(reaped,Ok(Ok(_))){let cleanup=io::Error::other("Cron adapter reap unconfirmed");let _=observation.native_failure("dependency_cleanup_uncertain","Cron adapter cleanup failed",&cleanup,Default::default());}
            Err(error)
        },
    };
    if !stderr_eof {
        let drain=async{let mut buffer=[0;8192];loop{let n=stderr.read(&mut buffer).await?;if n==0{stderr_eof=true;break;}observation.stderr_bytes(&buffer[..n]);}Ok::<_,io::Error>(())};
        if !matches!(tokio::time::timeout(Duration::from_secs(3),drain).await,Ok(Ok(()))){let error=io::Error::other("Cron adapter stderr EOF unconfirmed");let _=observation.native_failure("dependency_cleanup_uncertain","Cron adapter drain failed",&error,Default::default());}
    }
    let observed=observation.finish(stderr_eof,serde_json::json!({"started":true,"exit_code":status.as_ref().ok().and_then(|s|s.code()),"settled":status.is_ok()}));
    let uncertain=|error:io::Error|Failure{report_id:None,error,effects_uncertain:writes};
    let status=status.map_err(uncertain)?;
    if !status.success(){return Err(uncertain(io::Error::other(format!("Cron invocation helper failed with exit {:?}; observation {}",status.code(),observed.observation_ref.observation_id))));}
    let reply:gate::Reply=protocol::codec::decode_detailed(&output,gate::REPLY_BYTES+1).map_err(|e|uncertain(io::Error::other(format!("Invalid Gate envelope: {e}"))))?;
    if output.last()!=Some(&b'\n') || output[..output.len()-1].contains(&b'\n') || reply.id!=id || observed.reporting_state!=protocol::observation::ReportingState::Valid || observed.terminal_summary.is_some() {
        return Err(uncertain(io::Error::other("Cron Gate adapter exchange did not settle cleanly")));
    }
    if let Some(failure)=reply.failure{return Err(Failure{report_id:None,error:io::Error::other(format!("Gate failed: {}; report {:?}",failure.code,failure.report_id)),effects_uncertain:failure.effects_uncertain});}
    if !reply.process.settled || !reply.process.stdout_eof || !reply.process.stderr_eof {return Err(uncertain(io::Error::other("Cron Gate process settlement unconfirmed")));}
    let bytes=base64::engine::general_purpose::STANDARD.decode(&reply.stdout_base64).map_err(|e|uncertain(native(e)))?;
    let product:protocol::component::Product<Reply>=protocol::codec::decode_detailed(&bytes,MAX_RESPONSE+1).map_err(|e|uncertain(native(e)))?;
    if bytes.last()!=Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n') || product.trace_id!=request.trace_id || product.request_id!=request.request_id || !crate::client::receipt_matches(command,&product.result){return Err(uncertain(io::Error::other("Cron Gate product mismatch")));}
    let reports=reply.observed_reports.ok_or_else(||uncertain(io::Error::other("Cron Gate reports unavailable")))?;
    let terminal=reports.terminal_for("mrc-cron",request.trace_id,request.request_id.as_deref(),reply.process.exit_code).map_err(|e|uncertain(native(e)))?;
    match (&product.result,reply.process.exit_code,terminal){
        (Reply::Error{..},Some(1),Some(_))|(Reply::Error{..},Some(0),None)=>Ok(product.result),
        (_,Some(0),None)=>Ok(product.result),
        _=>Err(uncertain(io::Error::other("Cron Gate product and process outcome disagree"))),
    }
}
