//! Compose one run from prepared input and explicit endpoint adapters.
use crate::{
    core,
    execute_endpoint::ExecuteEndpoint,
    observation::Observer,
    protocol::{Outcome, Request, Response},
    turn_endpoint::{TurnEndpoint, to_turn_context},
};
use tokio_util::sync::CancellationToken;
/// Caller supplies the run identity; the coordinator derives turn IDs and owns their artifact mapping.
pub async fn run(
    request: Request,
    run_id: String,
    cancel: &CancellationToken,
    observer: &mut impl Observer,
) -> Response {
    run_with_text(request,run_id,cancel,observer,None).await
}
/// Streaming is an explicit caller-owned product sink, independent of observations.
pub async fn run_with_text(
    request: Request, run_id:String, cancel:&CancellationToken,
    observer:&mut impl Observer, text:Option<&mut dyn crate::text::TextSink>,
) -> Response {
    let mut output_format=request.settings.output_format.clone();
    let session_id=request.mailbox.as_ref().and_then(|control|control.session_id.clone());
    let mut steering=crate::control::Mailbox::selected(request.mailbox,request.trace_id);
    let supplied_history_count = request.history.len();
    let supplied_items_count = request.items.len();
    let mut recorder=crate::recording::Recording::new(request.recording,supplied_history_count,request.trace_id,request.output_targets.clone());
    recorder.workdir=request.workdir.clone();
    let execution=serde_json::json!({"trace_id":request.trace_id,"run_id":run_id,"model":request.settings.model,"reasoning_effort":request.settings.reasoning_effort,
        "reasoning_summary":request.settings.reasoning_summary,"reasoning_context":request.settings.reasoning_context,"output_format":output_format});
    let publisher=crate::publication::Publisher::new(&request.output_targets,request.trace_id,"mrc-run",&run_id);
    publisher.emit_surface(protocol::output::Kind::Lifecycle,"interaction.admitting",&serde_json::json!({}));
    let admission=match steering.ready().await {
        Ok(())=>recorder.begin(&request.items,execution).await,
        Err(failure)=>Err(failure),
    };
    if admission.is_ok() {
        publisher.emit_surface(protocol::output::Kind::Lifecycle,"interaction.admitted",&mrc_wire_session::run::InteractionAdmitted{turn_number:request.turn_number,output_format:output_format.clone()});
    }
    let user_input=request.items.iter().filter_map(|entry|match entry {
        crate::core_contract::Entry::Message(message) if matches!(message.role,mrc_wire_provider::turn::Role::User)=>Some(message.clone()),
        _=>None,
    }).collect();
    let mut history = request.history;
    history.extend(request.items);
    let mut provider = TurnEndpoint::new(
        request.trace_id,
        request.turn_endpoint,
        request.response_url,
        request.credentials,
        request.request_timeout_seconds,
    );
    // Admission and current-input events share one ordered publication path.
    provider.select_outputs(request.output_targets.clone(), publisher);
    provider.user_input(user_input);
    provider.replay_limits=request.replay_limits;
    provider.tool_call_bytes=request.tool_call_bytes;
    provider.tool_interaction_window=request.tool_interaction_window;
    provider.tool_result_bytes=request.tool_result_bytes;
    provider.artifact=request.artifact.clone();
    provider.initial_entries(history.len());
    provider.select_streaming(text);
    let mut host = ExecuteEndpoint::new(
        request.trace_id,
        request.execute_endpoint,
        request.output_targets.clone(),
        request.tool_binaries,
        request.artifact,
        request.tool_timeout_seconds,
        run_id.clone(),
    );
    host.tool_targets=request.tool_targets;
    host.history_reader=request.history_window.as_ref().map(|w|(w.binary.clone(),w.reader.clone(),w.scope_bound));
    host.configure(request.tool_config,request.runtime,request.workdir,session_id,request.dynamic_reasoning);
    let mut summary = if let Err(failure) = admission {
        core::Outcome::failed(failure)
    } else if let Err(failure) = crate::core_contract::Recorder::checkpoint(&mut recorder,&history,&[],&[],&[]).await {
        core::Outcome::failed(failure)
    } else {
        let query_peer = steering.inspection_peer();
        let reader = host.live_scratch.clone();
        let stop = cancel.child_token();
        let work = async {
            let outcome = core::run_session_controlled(
                &mut provider, &mut host, &mut history, request.settings,
                core::Limits { max_turns:request.max_turns, max_tool_calls:request.max_tool_calls },
                cancel, observer, &mut recorder, &mut steering,
            ).await;
            stop.cancel();
            outcome
        };
        let observe = async {
            if let Some(peer) = query_peer {
                // Transport failures are reported at the mailbox boundary.
                let _ = peer.serve(reader,&stop).await;
            }
        };
        tokio::join!(work,observe).0
    };
    // Only the just-completed provider Turn can identify a refusal.
    let refusal = summary.status=="final" && history.last().is_some_and(|entry| match entry {
        crate::core_contract::Entry::Turn(native) => native["output"].as_array().into_iter().flatten()
            .filter(|item|item["type"]=="message" && item["phase"]!="commentary")
            .any(|item|item["content"].as_array().into_iter().flatten().any(|part|part["type"]=="refusal")),
        _ => false,
    });
    if refusal { output_format=Some(mrc_wire_provider::turn::OutputFormat::Text); }
    let note=if refusal && request.history_window.is_some() {
        Some("The provider returned an explicit refusal.".to_owned())
    } else if request.history_window.is_some() && summary.status=="final" {
        let note=summary.texts.last().and_then(|s|serde_json::from_str::<serde_json::Value>(s).ok())
            .and_then(|v|v["history_note"].as_str().map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned));
        if note.is_none(){summary=summary.stop(crate::core_contract::Failure::new("history_note_missing"));}
        note
    }else{None};
    if let Err(f)=steering.close().await {summary=summary.stop(f);}
    // A cancelled model call must not cancel the lifetime cleanup request.
    let terminals_closed=host.finish_terminals().await;
    let cancelled_work_stopped=terminals_closed && (summary.error_details.as_ref().is_some_and(|d|matches!(d.stage,"paused"|"before_dispatch")) || provider.cancelled_turn_stopped || host.cancelled_execution_stopped);
    let (artifacts,execution_responses)=host.into_parts();
    let carry_forward=if request.return_context && summary.status=="final" {Some(::mrc_wire_session::run::CarryForward{complete:true,history:to_turn_context(&history)})}else{None};
    let model_responses=provider.into_responses();
    let links=summary.links.clone();
    let evidence=request.include_evidence.then(||mrc_wire_session::run::Evidence {
        interaction_items: to_turn_context(&history[supplied_history_count..]),
        supplied_history_count,
        supplied_items_count,
        history: to_turn_context(&history),
        artifacts,
        execution_responses,
        model_responses,
    });
    let outcome=Outcome {
        version: 1,
        run_id:run_id.clone(),
        summary:summary.clone(),
        evidence,
        links,
        recording:recorder.status.clone(),
    };
    let mut response=Response::from_outcome(outcome,request.request_id,request.trace_id);
    if let Some(crate::protocol::ResponseResult::Complete(result))=&mut response.result {
        result.carry_forward=carry_forward;
        result.output_format=output_format;
        result.refusal=refusal.then_some(true);
    }
    // Establish production bounds before recording actual production settlement.
    // Stdout delivery has not occurred and is never claimed in State.
    if let Err(f)=crate::output::encode(&mut response) {summary=summary.stop(f);}
    if let Some(error)=&response.error {
        if Some(error.code)!=summary.error {summary=summary.stop(crate::core_contract::Failure {code:error.code,uncertain:response.settlement.is_some(),links:Default::default()});}
    }
    if let Err(f)=recorder.settle(&run_id,&summary,note.as_deref(),refusal).await {
        summary=summary.stop(f);
        response.links=summary.links.clone();
        response.status="failed";
        response.error=Some(crate::protocol::Error {code:summary.error.unwrap(),message:"Required interaction recording failed"});
        response.settlement=summary.effects_uncertain.then_some("uncertain");
        if let Some(crate::protocol::ResponseResult::Complete(result))=&mut response.result {result.result_complete=false;result.carry_forward=None;}
    } else if cancelled_work_stopped && response.error.as_ref().is_some_and(|e|e.code=="cancelled") {
        response.cancel_work_stopped=true;
    }
    match response.result.as_mut().unwrap() {
        crate::protocol::ResponseResult::Complete(result)=>result.recording=recorder.status,
        crate::protocol::ResponseResult::Undeliverable(result)=>result.recording=recorder.status,
    }
    response
}
