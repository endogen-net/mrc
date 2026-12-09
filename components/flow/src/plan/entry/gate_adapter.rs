use super::*;
use base64::Engine;
use tokio::io::{AsyncReadExt,AsyncWriteExt};
use std::{process::Stdio,time::Duration};
fn merge_report_refs(refs: &mut Vec<String>, incoming: impl IntoIterator<Item = String>) {
    for id in incoming {
        if !refs.contains(&id) {
            refs.push(id);
        }
    }
}

pub(super) async fn invoke(request:&wire::tools::Request,config:ToolConfig,cancel:&tokio_util::sync::CancellationToken)->io::Result<Value>{
    let id=fresh().to_string();
    let mut inner=json!({"protocol":"mrc-component","version":1,"trace_id":request.trace_id,"operation":request.operation,"input":request.input,"config":config.flow,"output_targets":request.output_targets});
    if let Some(id)=&request.request_id{inner["request_id"]=json!(id);}
    let call=gate::AdapterRequest{socket_path:config.runtime_gate.socket_path,call:gate::Request{protocol:gate::Protocol::Gate,version:gate::VERSION,id:id.clone(),target:"flow".into(),timeout_seconds:None,request:serde_json::from_value(inner).map_err(native)?}};
    call.validate().map_err(native)?;
    let mut bytes=wire::codec::encode(&call,gate::REQUEST_BYTES).map_err(native)?;bytes.push(b'\n');
    let expected=wire::error_store::Expected{component:Some("mrc-runtime-invoke".into()),trace_id:Some(request.trace_id),request_id:Some(id.clone()),operation:Some("invoke".into()),executable:Some(config.runtime_gate.adapter_binary.display().to_string())};
    let mut observation=mrc_invocation::observation::for_request("mrc-flow",env!("CARGO_PKG_VERSION"),expected,false)?;
    let mut child=match tokio::process::Command::new(&config.runtime_gate.adapter_binary).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).kill_on_drop(true).spawn(){
        Ok(c)=>c,Err(error)=>{
            let reports=observation.native_failure("dependency_spawn_failed","Flow invocation helper could not start",&error,Default::default()).into_iter().collect();
            observation.finish(true,json!({"started":false}));
            return Err(io::Error::other(client::BoundaryFailure{code:"dependency_spawn_failed".into(),uncertain:false,reports,detail:None}));
        }
    };
    let pid=child.id().expect("spawned PID");
    let mut stdin=child.stdin.take().unwrap();let mut stdout=child.stdout.take().unwrap();let mut stderr=child.stderr.take().unwrap();
    let mut output=Vec::new();let mut eof=false;
    let work=async {
        let write=async{stdin.write_all(&bytes).await?;stdin.shutdown().await?;drop(stdin);Ok::<_,io::Error>(())};
        let read=async{(&mut stdout).take((gate::REPLY_BYTES+2) as u64).read_to_end(&mut output).await?;if output.len()>gate::REPLY_BYTES+1{return Err(io::Error::other("Flow Gate reply bound exceeded"));}Ok(())};
        let errors=async{let mut b=[0;8192];loop{let n=stderr.read(&mut b).await?;if n==0{eof=true;break;}observation.stderr_bytes(&b[..n]);if observation.archive_failed(){return Err(io::Error::other("required Error retention failed"));}}Ok::<_,io::Error>(())};
        tokio::try_join!(write,read,errors)?;child.wait().await
    };
    let exchange=tokio::select!{r=work=>r,_=cancel.cancelled()=>Err(io::Error::other("Flow tool cancelled; effects may remain"))};
    let mut native_reports=Vec::new();
    let mut cleanup_uncertain=false;
    let status=match exchange{
        Ok(s)=>Ok(s),Err(e)=>{
            native_reports.extend(observation.native_failure("dependency_io_failed","Flow Gate helper exchange failed",&e,Default::default()));observation.mark_abnormal();
            if unsafe{libc::kill(-(pid as i32),libc::SIGKILL)}<0{let cleanup=io::Error::last_os_error();if cleanup.raw_os_error()!=Some(libc::ESRCH){cleanup_uncertain=true;native_reports.extend(observation.native_failure("dependency_cleanup_uncertain","Flow helper group cleanup failed",&cleanup,Default::default()));}}
            if !matches!(tokio::time::timeout(Duration::from_secs(3),child.wait()).await,Ok(Ok(_))){cleanup_uncertain=true;native_reports.extend(observation.native_failure("dependency_cleanup_uncertain","Flow helper reap unconfirmed",&io::Error::other("reap deadline"),Default::default()));}Err(e)
        }
    };
    if !eof {
        let drain=async{let mut b=[0;8192];loop{let n=stderr.read(&mut b).await?;if n==0{eof=true;break;}observation.stderr_bytes(&b[..n]);}Ok::<_,io::Error>(())};
        if !matches!(tokio::time::timeout(Duration::from_secs(3),drain).await,Ok(Ok(()))){cleanup_uncertain=true;native_reports.extend(observation.native_failure("dependency_cleanup_uncertain","Flow helper stderr drain unconfirmed",&io::Error::other("drain deadline"),Default::default()));}
    }
    let observed=observation.finish(eof,json!({"started":true,"exit_code":status.as_ref().ok().and_then(|s|s.code()),"settled":status.is_ok()}));
    merge_report_refs(&mut native_reports, observed.report_refs.iter().cloned());
    let status=status.map_err(|_|io::Error::other(client::BoundaryFailure{code:"dependency_io_failed".into(),uncertain:true,reports:native_reports.clone(),detail:None}))?;
    let retention_failed=matches!(observed.retention_state,wire::observation::RetentionState::Unconfirmed|wire::observation::RetentionState::Failed);
    if cleanup_uncertain||retention_failed||!status.success()||observed.reporting_state!=wire::observation::ReportingState::Valid||observed.terminal_summary.is_some(){
        let terminal=observed.terminal_summary.as_ref();
        if let Some(t)=terminal{merge_report_refs(&mut native_reports, [t.report_id.clone()]);}
        return Err(io::Error::other(client::BoundaryFailure{
            code:terminal.map_or_else(||"runtime_gate_failed".into(),|t|t.code.to_string()),
            uncertain:cleanup_uncertain||retention_failed||observed.reporting_state!=wire::observation::ReportingState::Valid||terminal.is_none_or(|t|t.settlement.is_some()),reports:native_reports,detail:None}));
    }
    let reply:gate::Reply=wire::codec::decode_detailed(&output,gate::REPLY_BYTES+1).map_err(native)?;
    if output.last()!=Some(&b'\n')||output[..output.len()-1].contains(&b'\n')||reply.id!=id{return Err(io::Error::other("Flow Gate correlation/framing mismatch"));}
    if let Some(f)=reply.failure{
        merge_report_refs(&mut native_reports, f.report_id);
        if let Some(reports)=reply.observed_reports{merge_report_refs(&mut native_reports, reports.report_refs);}
        return Err(io::Error::other(client::BoundaryFailure{code:f.code.to_string(),uncertain:f.effects_uncertain,reports:native_reports,detail:None}));
    }
    if !reply.process.settled||!reply.process.stdout_eof||!reply.process.stderr_eof{return Err(io::Error::other("Flow Gate settlement unconfirmed"));}
    let reports=reply.observed_reports.ok_or_else(||io::Error::other("Gate reports missing"))?;
    merge_report_refs(&mut native_reports, reports.report_refs.iter().cloned());
    let terminal=reports.terminal_for("mrc-flow",request.trace_id,request.request_id.as_deref(),reply.process.exit_code)
        .map_err(|_|io::Error::other(client::BoundaryFailure{code:"dependency_diagnostics_invalid".into(),uncertain:true,reports:native_reports.clone(),detail:None}))?;
    if let Some(t)=terminal{
        merge_report_refs(&mut native_reports, [t.report_id.clone()]);
        // Preserve the component's explicitly public failure detail. Never copy
        // raw stderr or an uncorrelated product into a model-visible message.
        let detail=(||->Option<String>{
            let bytes=base64::engine::general_purpose::STANDARD.decode(&reply.stdout_base64).ok()?;
            if bytes.last()!=Some(&b'\n')||bytes[..bytes.len()-1].contains(&b'\n'){return None;}
            let product:wire::component::Product<mrc_wire_automation::flow::FailureResult>=wire::codec::decode_detailed(&bytes,16*1024*1024).ok()?;
            if product.trace_id!=request.trace_id||product.request_id!=request.request_id||product.result.result_complete||product.result.report_id.as_deref()!=Some(t.report_id.as_str()){return None;}
            Some(product.result.error?.message)
        })();
        return Err(io::Error::other(client::BoundaryFailure{code:t.code.to_string(),uncertain:t.settlement.is_some(),reports:native_reports,detail}));
    }
    if reply.process.exit_code!=Some(0){return Err(io::Error::other(client::BoundaryFailure{code:"dependency_session_failed".into(),uncertain:true,reports:native_reports,detail:None}));}
    let bytes=base64::engine::general_purpose::STANDARD.decode(reply.stdout_base64).map_err(native)?;
    let product:wire::component::Product<Value>=wire::codec::decode_detailed(&bytes,16*1024*1024).map_err(native)?;
    if bytes.last()!=Some(&b'\n')||bytes[..bytes.len()-1].contains(&b'\n')||product.trace_id!=request.trace_id||product.request_id!=request.request_id{return Err(io::Error::other("Flow Gate product mismatch"));}
    if request.operation=="flow_list" {
        let page:Page=serde_json::from_value(product.result.clone()).map_err(native)?;
        if page.plans.len()>16||page.next_after.is_some()&&page.plans.last().map(|p|p.id)!=page.next_after{return Err(io::Error::other("Flow list page mismatch"));}
        for p in page.plans{p.validate().map_err(native)?;if request.input["queue_id"].as_str().is_some_and(|q|p.queue_id!=q){return Err(io::Error::other("Flow list Queue mismatch"));}}
    }else{
        let status:Status=serde_json::from_value(product.result.clone()).map_err(native)?;status.validate().map_err(native)?;
        if request.operation=="flow_create" {
            if Some(status.queue_id.as_str())!=request.input["queue_id"].as_str()||Some(status.session_id.as_str())!=request.input["session_id"].as_str()||json!(status.steps)!=request.input["steps"]{return Err(io::Error::other("Flow creation receipt differs from requested Queue, Session or steps"));}
        }else if Some(status.id.to_string().as_str())!=request.input["id"].as_str(){return Err(io::Error::other("Flow product identity mismatch"));}
    }
    Ok(product.result)
}
