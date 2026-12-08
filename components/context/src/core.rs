use serde_json::json;
use crate::{contract::Outcome, domain::{Build, SourceSnapshot}, session::Cancellation, sources::Sources};

pub fn build(build: Build, cancellation: &Cancellation, trace_id: mrc_discovery_protocol::correlation::TraceId, output_targets:&[mrc_discovery_protocol::output::Target]) -> Outcome {
    let deadline = crate::domain::deadline(build.limits.build_timeout_seconds);
    let snapshot = match read_sources(&build, cancellation, deadline, trace_id, output_targets) {
        Ok(snapshot) => snapshot, Err(error) => return error,
    };
    if cancellation.requested() { return Outcome::cancelled(); }
    match crate::assembly::prepare(&build, &snapshot, cancellation, deadline) {
        Ok(prepared) => {
            let mut outcome = Outcome::completed(json!({
            "instructions":prepared.instructions, "history":prepared.history,
            "sources":{
                "scope_id":build.scope.0,
                "policies":snapshot.policies.iter().map(|p| json!({"document_id":p.reference.document,
                    "revision":p.reference.revision})).collect::<Vec<_>>(),
                "consolidation":snapshot.consolidation.as_ref().map(|c| json!({"id":c.id,"revision":c.revision,
                    "coverage":{"through_ordinal":c.through,"through_interaction_id":c.boundary}})),
                "history":{"after_ordinal":snapshot.raw_after(build.window.as_ref()),"through_ordinal":snapshot.through,"complete":true,
                    "interactions":snapshot.history.iter().map(|r| json!({"id":r.id,"ordinal":r.ordinal,"settled":r.settled,"outcome":r.outcome.as_deref().unwrap_or("unknown")})).collect::<Vec<_>>()}
            },
            "budget":{"unit":"serialized_utf8_bytes", "limit":build.limits.budget_bytes,
                "used":prepared.used, "source_bytes":snapshot.bytes},
            "replay":{"format":"openai_responses_v1", "projection":match build.replay { crate::domain::ReplayFormat::OpenAiResponsesV1 => "execution_replay_v1", crate::domain::ReplayFormat::ConversationV1 => "conversation_v1" }, "excluded_developer_messages":prepared.developer,
                "excluded_readable_reasoning":prepared.reasoning, "excluded_interactions":prepared.excluded}
        }));
            if let Some(windows)=prepared.windows {outcome.result.as_mut().unwrap()["windows"]=json!(windows);}
            outcome.stats=Some(prepared.stats);
            outcome
        },
        Err(error) => error,
    }
}

pub(crate) fn read_sources(build: &Build, cancellation: &Cancellation, deadline: Option<std::time::Instant>, trace_id: mrc_discovery_protocol::correlation::TraceId, output_targets:&[mrc_discovery_protocol::output::Target]) -> Result<SourceSnapshot, Outcome> {
    let mut sources = Sources::new(&build.limits, cancellation, deadline, trace_id, output_targets);
    let mut policies = Vec::new();
    for reference in &build.policies { policies.push(sources.policy(build.policy.as_ref().expect("admitted pinned Policy source"), reference)?); }
    let consolidation = match &build.understanding {
        Some(source) => sources.current(source, &build.scope)?,
        None => None,
    };
    let after = consolidation.as_ref().map_or(0, |c| c.through);
    if let Some(c) = &consolidation && let Some(id) = &c.boundary {
        if !sources.check_boundary(&build.state,&build.scope,id,c.through)? {
            return Err(Outcome::failed("coverage_invalid", "Consolidation coverage is not a same-scope settled State boundary"));
        }
    }
    let mut history = Vec::new();
    let (mut cursor, mut upper, notes)=match &build.window {
        Some(window)=>{
            let page=sources.window(&build.state,&build.scope,after,window)?;
            (page.recent_after,Some(page.through_ordinal),page.notes)
        },
        None=>(after,None,Vec::new()),
    };
    let raw_start=cursor;
    loop {
        if upper==Some(cursor){break;}
        let previous = cursor;
        let page = sources.history(&build.state, &build.scope, cursor, upper, matches!(build.replay,crate::domain::ReplayFormat::ConversationV1))?;
        if page.through < after || upper.is_some_and(|u| u != page.through) {
            return Err(Outcome::failed("history_invalid", "History fixed upper boundary is inconsistent"));
        }
        upper = Some(page.through);
        if page.through - raw_start > build.limits.max_history_interactions {
            return Err(Outcome::limit("history_limit", "Post-coverage history exceeds the declared interaction bound"));
        }
        for record in page.entries {
            if record.scope != build.scope.0 || record.ordinal != cursor + 1 || record.ordinal > page.through {
                return Err(Outcome::failed("history_invalid", "History records do not cover the selected fixed interval in order"));
            }
            if record.legacy { return Err(Outcome::failed("history_unsupported", "Selected history contains unsupported legacy evidence")); }
            cursor = record.ordinal;
            history.push(record);
        }
        match page.next {
            None if cursor == page.through => break,
            Some(next) if next == cursor && next < page.through && next > previous => (),
            _ => return Err(Outcome::failed("history_invalid", "History pagination does not account for the complete fixed interval")),
        }
        // cursor equals the declared continuation; do not infer completion from
        // page length or from whether a record has replayable evidence.
    }
    sources.check_stopped()?;
    Ok(SourceSnapshot { notes, policies, consolidation, history, after, through:upper.expect("first history page"), bytes:sources.bytes })
}
