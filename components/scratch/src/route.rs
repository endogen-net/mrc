//! Goal Scratch adapter. Gate alone selects the storage host and owner config.
use crate::{Fault,Result,Terminal,compare};
use protocol::{tools::Request, message::ErrorOutcome, interfaces::runtime_gate as gate, interfaces::invocation::Endpoint};
use serde_json::{Value,json};
use base64::{Engine,engine::general_purpose::STANDARD};
use std::time::Duration;

fn failed(code:&str,uncertain:bool)->Fault {
    Fault::dependency(json!({"status":"failed","error":{"code":code},"settlement":if uncertain{"uncertain"}else{"confirmed"}}))
}
fn invocation(f:mrc_invocation::failure::Failure)->Fault {
    Fault{terminal:Some(Terminal{code:f.code.into(),outcome:if f.code=="cancelled" && !f.uncertain {ErrorOutcome::Cancelled}else{ErrorOutcome::Failed},
        uncertain:f.uncertain,causes:f.links.causes,dependencies:f.links.dependencies}),..Fault::binding()}
}
pub fn goal(req:&Request,reporter:&mrc_reporting::Context)->Result<Value>{
    let cfg:gate::Binding=serde_json::from_value(req.config.get("goal_scratch_gate").unwrap_or(&req.config["runtime_gate"]).clone()).map_err(|_|Fault::binding())?;
    use protocol::validation::Validate;
    cfg.validate().map_err(|_|Fault::binding())?;
    let scratch=&req.config["scratch"];
    scratch["goal_id"].as_str().filter(|s|!s.is_empty()).ok_or_else(Fault::binding)?;
    let mut binding=serde_json::Map::new();
    for key in ["goal_id","run_id","turn","call_id","index"] {
        if let Some(value)=scratch.get(key){binding.insert(key.into(),value.clone());}
    }
    let id=mrc_reporting::fresh_id();
    let owner_id=mrc_reporting::fresh_id();
    let owner=json!({"protocol":"mrc-component","version":1,"trace_id":req.trace_id,"request_id":owner_id,
        "operation":"goal_scratch_invoke","input":{"operation":req.operation,"input":req.input,"binding":binding},
        "config":{},"output_targets":req.output_targets});
    let adapter=gate::AdapterRequest{socket_path:cfg.socket_path,call:gate::Request{
        protocol:gate::Protocol::Gate,version:gate::VERSION,id:id.clone(),target:"goal_scratch".into(),timeout_seconds:None,
        request:serde_json::from_value(owner).map_err(|_|Fault::binding())?}};
    let endpoint=Endpoint{command:cfg.adapter_binary,args:vec!["invoke".into()],ssh:None,discovery:None,client:None};
    let mut bytes=serde_json::to_vec(&adapter).map_err(|_|Fault::binding())?;bytes.push(b'\n');
    let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e|Fault::io(e,std::path::Path::new("runtime_gate")))?;
    let captured=runtime.block_on(async {
        let token=tokio_util::sync::CancellationToken::new();
        if compare::cancelled(){token.cancel();}
        let selection=mrc_invocation::observation::RetentionSelection::from_env().map_err(|_|mrc_invocation::failure::Failure::new("input_invalid"))?;
        // Zero selects no active-work deadline. Gate and Invocation retain
        // their existing bounded post-exit cleanup policy.
        let call=mrc_invocation::exchange::invoke_bounded_reported(&endpoint,bytes,Duration::ZERO,&token,gate::REPLY_BYTES,reporter.clone(),selection);
        tokio::pin!(call);
        let mut tick=tokio::time::interval(Duration::from_millis(10));
        loop{tokio::select!{result=&mut call=>break result,_=tick.tick()=>if compare::cancelled(){token.cancel();}}}
    }).map_err(invocation)?;
    let helper=&captured.observed_reports;
    // Cancellation may kill a pending helper before it can emit a terminal
    // report. Preserve the Invocation interruption and its settlement first.
    if compare::cancelled() || captured.interruption.as_ref().is_some_and(|failure|failure.code=="cancelled") {
        return Err(invocation(captured.interruption.unwrap_or_else(||mrc_invocation::failure::Failure::uncertain("cancelled").observed(helper))));
    }
    let helper_terminal=helper.terminal_for("mrc-runtime-invoke",req.trace_id,Some(&id),captured.exit)
        .map_err(|_|failed("dependency_diagnostics_invalid",true))?;
    if captured.exit!=Some(0)||helper_terminal.is_some(){
        if let Some(f)=captured.interruption{return Err(invocation(f));}
        return Err(invocation(mrc_invocation::failure::Failure::uncertain("runtime_gate_failed").observed(helper)));
    }
    let reply:gate::Reply=protocol::codec::decode(&captured.bytes,gate::REPLY_BYTES).map_err(|_|failed("dependency_response_invalid",true))?;
    if reply.id!=id{return Err(failed("dependency_response_invalid",true));}
    if let Some(f)=reply.failure{
        let mut failure=failed("runtime_gate_failed",f.effects_uncertain);
        if let Some(t)=failure.terminal.as_mut(){t.causes.extend(f.report_id);t.dependencies.push(helper.observation_ref.clone());}
        return Err(failure);
    }
    let reports=reply.observed_reports.as_ref().ok_or_else(||failed("dependency_diagnostics_invalid",true))?;
    let terminal=reports.terminal_for("mrc-goal-scratch",req.trace_id,Some(&owner_id),reply.process.exit_code)
        .map_err(|_|failed("dependency_diagnostics_invalid",true))?;
    if let Some(t)=terminal {
        return Err(Fault{terminal:Some(Terminal{code:t.code.clone(),outcome:t.outcome.clone(),uncertain:t.settlement.is_some(),
            causes:vec![t.report_id.clone()],dependencies:vec![reports.observation_ref.clone(),helper.observation_ref.clone()]}),..Fault::binding()});
    }
    if reply.process.exit_code!=Some(0)||!reply.process.stdout_eof||!reply.process.stderr_eof{return Err(failed("dependency_session_failed",true));}
    let bytes=STANDARD.decode(&reply.stdout_base64).map_err(|_|failed("dependency_response_invalid",true))?;
    let product:protocol::component::Product<Value>=protocol::codec::decode(&bytes,crate::LIMIT).map_err(|_|failed("dependency_response_invalid",true))?;
    if product.trace_id!=req.trace_id||product.request_id.as_deref()!=Some(&owner_id)||product.result["result_complete"]==false{
        return Err(failed("dependency_response_invalid",true));
    }
    Ok(product.result)
}
