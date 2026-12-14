//! The single owner of ephemeral interaction state and strictly sequential dispatch.
use crate::core_contract::*;
use crate::observation::{Event, Ignore, Observer};
use serde::Serialize;
#[derive(Clone, Debug, Serialize)]
pub struct ErrorDetails {
    pub stage: &'static str,
    pub turn: Option<usize>,
    pub tool_index: Option<usize>,
}
use std::collections::HashSet;
use tokio_util::sync::CancellationToken;
#[derive(Clone, Debug, Serialize)]
pub struct Outcome {
    pub version: u8,
    pub status: &'static str,
    pub texts: Vec<String>,
    pub turns: usize,
    pub tool_calls_completed: usize,
    pub error: Option<&'static str>,
    pub effects_uncertain: bool,
    #[serde(skip)] pub links:crate::dependency_records::Links,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_details: Option<ErrorDetails>,
}
impl Outcome {
    pub fn failed(f: Failure) -> Self {
        Self {
            version: 1,
            status: if f.uncertain {
                "failed"
            } else if f.code == "cancelled" {
                "cancelled"
            } else if matches!(f.code, "auth_limit" | "provider_limit" | "execute_limit" | "response_limit" | "recording_limit") {
                "limit"
            } else {
                "failed"
            },
            texts: vec![],
            turns: 0,
            tool_calls_completed: 0,
            error: Some(f.code),
            effects_uncertain: f.uncertain,links:f.links,
            error_details: Some(ErrorDetails {
                stage: "setup",
                turn: None,
                tool_index: None,
            }),
        }
    }
    pub(crate) fn stop(mut self, f: Failure) -> Self {
        self.status = if f.uncertain {
            "failed"
        } else if f.code == "cancelled" {
            "cancelled"
        } else if matches!(f.code, "auth_limit" | "provider_limit" | "execute_limit" | "response_limit" | "recording_limit") {
            "limit"
        } else {
            "failed"
        };
        self.error = Some(f.code);
        self.effects_uncertain = f.uncertain;
        self.links.merge(f.links);
        self
    }
}
pub async fn run<P: Provider, H: ToolHost>(
    provider: &mut P,
    host: &mut H,
    messages: Vec<Message>,
    settings: Settings,
    max_turns: usize,
    cancel: &CancellationToken,
) -> Outcome {
    run_observed(
        provider,
        host,
        messages,
        settings,
        max_turns,
        cancel,
        &mut Ignore,
    )
    .await
}
pub async fn run_observed<P: Provider, H: ToolHost>(
    provider: &mut P,
    host: &mut H,
    messages: Vec<Message>,
    settings: Settings,
    max_turns: usize,
    cancel: &CancellationToken,
    observer: &mut impl Observer,
) -> Outcome {
    let mut history: Vec<Entry<P::Replay>> = messages.into_iter().map(Entry::Message).collect();
    run_session(
        provider,
        host,
        &mut history,
        settings,
        Limits {
            max_turns: Some(max_turns),
            max_tool_calls: None,
        },
        cancel,
        observer,
    )
    .await
}
/// Coordinate against caller-owned initial/final conversation; mutations have one owner here.
#[derive(Clone, Copy, Default)]
pub struct Limits {
    pub max_turns: Option<usize>,
    pub max_tool_calls: Option<usize>,
}
pub async fn run_session<P: Provider, H: ToolHost>(
    provider: &mut P,
    host: &mut H,
    history: &mut Vec<Entry<P::Replay>>,
    settings: Settings,
    limits: Limits,
    cancel: &CancellationToken,
    observer: &mut impl Observer,
) -> Outcome {
    run_session_recorded(provider,host,history,settings,limits,cancel,observer,&mut Stateless).await
}
pub async fn run_session_recorded<P:Provider,H:ToolHost>(
    provider:&mut P, host:&mut H, history:&mut Vec<Entry<P::Replay>>, settings:Settings,
    limits:Limits, cancel:&CancellationToken, observer:&mut impl Observer,
    recorder:&mut impl Recorder<P::Replay>,
) -> Outcome {
    run_session_controlled(provider,host,history,settings,limits,cancel,observer,recorder,&mut crate::control::Disabled).await
}
pub async fn run_session_controlled<P:Provider,H:ToolHost>(
    provider:&mut P, host:&mut H, history:&mut Vec<Entry<P::Replay>>, settings:Settings,
    limits:Limits, cancel:&CancellationToken, observer:&mut impl Observer,
    recorder:&mut impl Recorder<P::Replay>, steering:&mut impl crate::control::Input,
) -> Outcome {
    let outcome=run_loop(provider,host,history,settings,limits,cancel,observer,recorder,steering).await;
    // Cancellation or a preparation failure can leave a selection
    // without a next request. Never publish that selection as successful.
    if outcome.status!="final" && abandon_recalls(history) {
        if let Err(mut failure)=recorder.checkpoint(history,provider.received(),host.received(),host.artifacts()).await {
            failure.uncertain |= outcome.effects_uncertain;
            return outcome.stop(failure);
        }
    }
    outcome
}

fn abandon_recalls<R>(history:&mut [Entry<R>])->bool {
    let mut changed=false;
    for entry in history {
        if let Entry::PendingRecall {id,..}=entry {
            *entry=Entry::ToolResult { id:id.clone(), output:serde_json::json!({
                "is_error":true,"error":{"code":"continuation_recall_not_prepared",
                    "message":"The Run ended before the next request was prepared."}
            }) };
            changed=true;
        }
    }
    changed
}

#[cfg(test)]
#[test]
fn abandoned_recall_leaves_other_results_unchanged() {
    let selected=serde_json::json!({"selected_for_next_request":[1,2]});
    let mut history:Vec<Entry<()>>=vec![
        Entry::PendingRecall{id:"pending".into(),output:selected.clone()},
        Entry::ToolResult{id:"complete".into(),output:selected.clone()},
    ];
    assert!(abandon_recalls(&mut history));
    assert!(matches!(&history[0], Entry::ToolResult{id,output}
        if id=="pending" && output["error"]["code"]=="continuation_recall_not_prepared"
        && output.get("selected_for_next_request").is_none()));
    assert!(matches!(&history[1], Entry::ToolResult{id,output} if id=="complete" && *output==selected));
    assert!(!abandon_recalls(&mut history));
}

async fn run_loop<P:Provider,H:ToolHost>(
    provider:&mut P, host:&mut H, history:&mut Vec<Entry<P::Replay>>, mut settings:Settings,
    limits:Limits, cancel:&CancellationToken, observer:&mut impl Observer,
    recorder:&mut impl Recorder<P::Replay>, steering:&mut impl crate::control::Input,
) -> Outcome {
    use mrc_wire_session::run::REASONING_TOOL;
    let dynamic_reasoning = host.dynamic_reasoning();
    let mut pending_effort = None;
    let mut paused=false;
    let Limits {
        max_turns,
        max_tool_calls,
    } = limits;
    let mut out = Outcome {
        version: 1,
        status: "limit",
        texts: vec![],
        turns: 0,
        tool_calls_completed: 0,
        error: Some("turn_limit"),
        effects_uncertain: false,links:Default::default(),
        error_details: None,
    };
    let mut seen: HashSet<String> = history
        .iter()
        .filter_map(|e| match e {
            Entry::ToolResult { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    loop {
        if max_turns.is_some_and(|limit| out.turns >= limit) {
            return out;
        }
        let index = out.turns;
        if cancel.is_cancelled() {
            return out.stop(Failure::new("cancelled"));
        }
        out.error_details = Some(ErrorDetails {
            stage: "workspace",
            turn: Some(index + 1),
            tool_index: None,
        });
        observer.emit(Event::WorkspaceStarted {turn:index+1});
        let begun=host.begin_turn(index + 1, cancel).await;
        if let Ok(context)=&begun { history.extend(context.iter().cloned().map(Entry::Message)); }
        if let Err(f)=recorder.checkpoint(history,provider.received(),host.received(),host.artifacts()).await { return out.stop(Failure {code:f.code,uncertain:f.uncertain||begun.as_ref().err().is_some_and(|f|f.uncertain),links:{let mut links=f.links;if let Err(prior)=&begun{links.merge(prior.links.clone());}links}}); }
        if let Err(f)=begun { return out.stop(f); }
        observer.emit(Event::ToolsDiscovering {turn:index+1});
        let discovered=host.discover(cancel).await;
        if let Ok(context)=&discovered {history.extend(context.iter().cloned().map(Entry::Message));}
        if let Err(f)=recorder.checkpoint(history,provider.received(),host.received(),host.artifacts()).await { return out.stop(Failure {code:f.code,uncertain:f.uncertain||discovered.as_ref().err().is_some_and(|f|f.uncertain),links:{let mut links=f.links;if let Err(prior)=&discovered{links.merge(prior.links.clone());}links}}); }
        if let Err(f)=discovered {return out.stop(f);}
        let mut tools = host.definitions();
        crate::reasoning::configure(&mut tools, dynamic_reasoning);
        provider.set_tools(tools);
        match host.scratch(cancel).await {
            Ok(view)=>provider.scratch(view),
            Err(failure)=>return out.stop(failure),
        }
        out.error_details = Some(ErrorDetails {
            stage: "model",
            turn: Some(index + 1),
            tool_index: None,
        });
        if let Err(f)=apply_controls(provider,host,history,recorder,steering,&mut settings,&mut pending_effort,false,&mut paused,observer,out.tool_calls_completed,Some((index+1,None)),cancel).await {if paused && f.code=="cancelled"{out.error_details.as_mut().unwrap().stage="paused";}return out.stop(f);}
        observer.emit(Event::ModelStarted { turn: index + 1 });
        let prepared = provider.turn_recorded(history, &settings, cancel,
            async |entries: &[Entry<P::Replay>], model: &[serde_json::Value]| {
                recorder.checkpoint(entries,model,host.received(),host.artifacts()).await
            }).await;
        let turn = match prepared {
            Ok(t) => t,
            Err(f) => {
                if let Err(recording)=recorder.checkpoint(history,provider.received(),host.received(),host.artifacts()).await { return out.stop(Failure {code:recording.code,uncertain:f.uncertain||recording.uncertain,links:{let mut links=f.links;links.merge(recording.links);links}}); }
                return out.stop(f);
            }
        };
        out.turns += 1;
        history.push(Entry::Turn(turn.replay));
        let has_text = !turn.text.is_empty();
        if has_text || turn.calls.is_empty() {
            out.texts.push(turn.text);
        }
        let after_turn=provider.after_turn();
        if let Err(f)=recorder.checkpoint(history,provider.received(),host.received(),host.artifacts()).await { return out.stop(Failure {code:f.code,uncertain:f.uncertain||after_turn.as_ref().err().is_some_and(|f|f.uncertain),links:{let mut links=f.links;if let Err(prior)=&after_turn{links.merge(prior.links.clone());}links}}); }
        if let Err(f) = after_turn {
            return out.stop(f);
        }
        if turn.calls.is_empty() {
            // Atomically close admission only if no input remains. A final response
            // with queued steering must yield another model turn, not lose input.
            if max_turns.is_none_or(|limit| out.turns < limit) {
                match apply_controls(provider,host,history,recorder,steering,&mut settings,&mut pending_effort,true,&mut paused,observer,out.tool_calls_completed,None,cancel).await {
                    Ok(true)=>continue,
                    Ok(false)=>{},
                    Err(f)=>return out.stop(f),
                }
            }
            out.status = "final";
            out.error = None;
            out.error_details = None;
            return out;
        }
        if cancel.is_cancelled() {
            return out.stop(Failure::new("cancelled"));
        }
        // Validate all IDs before effects, including duplicates across turns (never replay).
        for c in &turn.calls {
            if c.id.is_empty() || !seen.insert(c.id.clone()) {
                return out.stop(Failure::new("duplicate_or_empty_call_id"));
            }
        }
        // Do not start side effects when no turn remains to consume their results.
        if max_turns.is_some_and(|limit| out.turns >= limit) {
            out.error_details = Some(ErrorDetails {
                stage: "limit",
                turn: Some(index + 1),
                tool_index: None,
            });
            return out;
        }
        if max_tool_calls.is_some_and(|limit| turn.calls.len() > limit.saturating_sub(out.tool_calls_completed)) {
            out.error = Some("tool_call_limit");
            out.error_details = Some(ErrorDetails {
                stage: "limit",
                turn: Some(index + 1),
                tool_index: None,
            });
            return out;
        }
        // Check the entire batch before executing any sibling. A disabled
        // reserved name cannot fall through to an older Host registration.
        if !dynamic_reasoning && turn.calls.iter().any(|c| c.name == REASONING_TOOL) {
            return out.stop(Failure::new("unknown_tool"));
        }
        let local = |call: &Call| call.name == REASONING_TOOL || provider.owns_call(&call.name);
        let external = if turn.calls.iter().any(&local) {
            std::borrow::Cow::Owned(turn.calls.iter().filter(|call| !local(call)).cloned().collect::<Vec<_>>())
        } else {
            std::borrow::Cow::Borrowed(turn.calls.as_slice())
        };
        if let Err(f) = host.prepare_calls(&external, cancel).await {
            return out.stop(f);
        }
        if turn.calls.len() > 1 {
            observer.emit(Event::ToolBatch {
                turn: index + 1,
                tool_calls: turn.calls.len(),
            });
        }
        for (tool_index, call) in turn.calls.into_iter().enumerate() {
            out.error_details = Some(ErrorDetails {
                stage: "tool",
                turn: Some(index + 1),
                tool_index: Some(tool_index + 1),
            });
            if let Err(f)=apply_controls(provider,host,history,recorder,steering,&mut settings,
                &mut pending_effort,false,&mut paused,observer,out.tool_calls_completed,Some((index+1,Some(&call))),cancel).await {
                if paused && f.code=="cancelled" {out.error_details.as_mut().unwrap().stage="paused";}
                return out.stop(f);
            }
            observer.emit(Event::ToolStarted {
                turn: index + 1,
                tool_index: tool_index + 1,
            });
            if cancel.is_cancelled() {
                out.error_details.as_mut().unwrap().stage="before_dispatch";
                return out.stop(Failure::new("cancelled"));
            }
            let executed=if call.name == REASONING_TOOL {
                let result = crate::reasoning::request(&call.arguments, &mut pending_effort);
                provider.retain_local(result, cancel).await
                    .map(|output| Entry::ToolResult { id: call.id, output })
            } else if provider.owns_call(&call.name) {
                provider.local_result(&call,cancel).await
            } else {
                host.execute(&call,cancel).await.map(|output| Entry::ToolResult{id:call.id,output})
            };
            let result = match executed {
                Ok(r) => r,
                Err(f) => {
                    if let Err(recording)=recorder.checkpoint(history,provider.received(),host.received(),host.artifacts()).await { return out.stop(Failure {code:recording.code,uncertain:f.uncertain||recording.uncertain,links:{let mut links=f.links;links.merge(recording.links);links}}); }
                    return out.stop(f);
                }
            };
            out.tool_calls_completed += 1;
            history.push(result);
            let after_call=host.after_call();
            if let Err(f)=recorder.checkpoint(history,provider.received(),host.received(),host.artifacts()).await { return out.stop(Failure {code:f.code,uncertain:f.uncertain||after_call.as_ref().err().is_some_and(|f|f.uncertain),links:{let mut links=f.links;if let Err(prior)=&after_call{links.merge(prior.links.clone());}links}}); }
            if let Err(f) = after_call {
                return out.stop(f);
            }
            observer.emit(Event::ToolCompleted {
                turn: index + 1,
                tool_index: tool_index + 1,
            });
        }
    }
}

// Text input may request another invocation; settings alone never do.
#[allow(clippy::too_many_arguments)]
async fn apply_controls<P:Provider,H:ToolHost>(provider:&mut P,host:&H,history:&mut Vec<Entry<P::Replay>>,
    recorder:&mut impl Recorder<P::Replay>,controls:&mut impl crate::control::Input,
    settings:&mut Settings,pending_effort:&mut Option<(::protocol::TraceId,Effort)>,finish:bool,paused:&mut bool,observer:&mut impl Observer,completed:usize,boundary:Option<(usize,Option<&Call>)>,cancel:&CancellationToken)->Result<bool,Failure> {
    use mrc_wire_session::run::{RuntimeControl, RuntimeChange};
    let tool_boundary=boundary.is_some_and(|(_,call)|call.is_some());
    let mut waiting=None;
    let mut changed=true;
    loop {
    let was_paused=*paused;
    let messages=match waiting.take(){
        Some(known)=>controls.wait(known,cancel).await?,
        None=>controls.read(finish,cancel).await?,
    };
    let mut ids=Vec::new();
    let mut deferred=Vec::new();
    let mut input=Vec::new();
    for message in messages {
        match message.command {
            RuntimeControl::Scratch{}=>{deferred.push(message.submission_id);continue;},
            RuntimeControl::Pause{}=>{changed|=!*paused;*paused=true;},
            RuntimeControl::Resume{}=>{changed|=*paused;*paused=false;},
            _ if tool_boundary=>{deferred.push(message.submission_id);continue;},
            RuntimeControl::Steering{text}=>input.push(Message{role:Role::User,content:text}),
            RuntimeControl::SetReasoningEffort{effort}=>*pending_effort=Some((message.submission_id,effort)),
        }
        ids.push(message.submission_id);
    }
    let has_input=!input.is_empty();
    if has_input {
        recorder.steering(completed);
        history.extend(input.iter().cloned().map(Entry::Message));
        // Consumption follows confirmed conversation persistence.
        recorder.checkpoint(history,provider.received(),host.received(),host.artifacts()).await?;
    }
    let had_messages=!ids.is_empty();
    if had_messages {controls.ack(ids,cancel).await?;}
    if has_input {provider.steering_input(input);}
    // Final-response inspection can collect settings, but only the next normal
    // invocation boundary may apply them. This also coalesces boundary races.
    if let Some((turn,call))=boundary {
        if changed {
            let last=completed+usize::from(!*paused && call.is_some());
            let mut view=serde_json::json!({"paused":*paused,"turn":turn,"dispatched":last,
                "phase":if *paused{"paused"}else if call.is_some(){"executing"}else{"model"}});
            if let Some(call)=call {
                view["call_number"]=serde_json::json!(completed+1);
                // Keep raw arguments in State. This cursor is also visible to Host.
                view["name"]=serde_json::json!(call.name.chars().take(128).collect::<String>());
            }
            controls.position(view).await?;
            if *paused!=was_paused {
                if *paused{observer.emit(Event::Paused{turn,next_tool:call.map(|_|completed+1)});}
                else{observer.emit(Event::Resumed{turn});}
            }
            changed=false;
        }
        if *paused {waiting=Some(deferred);continue;}
    }
    if !finish && !tool_boundary && let Some((id,effort))=pending_effort.take() && settings.reasoning_effort!=effort {
        let previous=std::mem::replace(&mut settings.reasoning_effort,effort.clone());
        provider.runtime_change(id,RuntimeChange::ReasoningEffort{previous,effort});
    }
    // Drain settings-only updates before an atomic empty-mailbox close. Host
    // need not know which operation is allowed to cause another model turn.
    if finish && !has_input && had_messages {continue;}
    return Ok(has_input);
    }
}
