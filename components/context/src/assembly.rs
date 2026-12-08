//! Context-owned instruction composition and bounded history projection.
//! Ordinary conversation uses Run's terminal-answer contract. Explicit legacy
//! execution replay retains canonical provider output without normalization.
use std::{collections::{HashSet, VecDeque}, time::Instant};
use serde_json::{Value, json};
use crate::{contract::Outcome, domain::*, session::Cancellation};

pub struct Prepared {
    pub windows: Option<mrc_discovery_protocol::interfaces::context::WindowStats>,
    pub instructions: String, pub history: Vec<Value>, pub used: usize,
    pub developer: usize, pub reasoning: usize,
    pub stats: Value,
    pub excluded: Vec<mrc_discovery_protocol::interfaces::context::ExcludedInteraction>,
}
fn unsupported() -> Outcome { Outcome::failed("history_unsupported", "Selected evidence has no unambiguous supported replay representation") }
fn invalid() -> Outcome { Outcome::failed("continuation_invalid", "Continuation violates the declared Responses v1 replay contract") }
fn unmatched() -> Outcome { Outcome::failed("history_incomplete", "Selected history has incomplete or unmatched conversation evidence") }

fn check_stopped(cancellation: &Cancellation, deadline: Option<Instant>) -> Result<(), Outcome> {
    if cancellation.requested() { return Err(Outcome::cancelled()); }
    if deadline.is_some_and(|end| Instant::now() >= end) { return Err(Outcome::limit("build_timeout", "Build deadline exceeded")); }
    Ok(())
}

// Return only correlation IDs. Interpretation remains with Turn; all output
// objects are validated before projecting readable items for another Run.
fn calls(provider: &str, data: &Value, cancellation: &Cancellation, deadline: Option<Instant>) -> Result<Vec<String>, Outcome> {
    if provider != "openai_responses" || data["provider"] != provider || data["version"].as_u64() != Some(1)
        || !data.as_object().is_some_and(|m| m.len() == 3) { return Err(invalid()); }
    let output = data["output"].as_array().ok_or_else(invalid)?;
    let mut ids = Vec::new();
    for item in output {
        check_stopped(cancellation, deadline)?;
        if !item.is_object() { return Err(invalid()); }
        match item["type"].as_str() {
            Some("reasoning") => (), // All provider reasoning fields are opaque.
            Some("message") => {
                if item["role"] != "assistant" || item["status"] != "completed" { return Err(invalid()); }
                for part in item["content"].as_array().ok_or_else(invalid)? {
                    check_stopped(cancellation, deadline)?;
                    let field = match part["type"].as_str() {
                        Some("output_text") => "text", Some("refusal") => "refusal", _ => return Err(invalid()),
                    };
                    part[field].as_str().ok_or_else(invalid)?;
                }
            },
            Some("function_call") => {
                if item["status"] != "completed" || item.get("namespace").is_some_and(|v| v != "mrc")
                    || item.get("async").is_some_and(|v| !v.is_null() && v != false) { return Err(invalid()); }
                let id = item["call_id"].as_str().filter(|s| !s.is_empty()).ok_or_else(invalid)?;
                item["name"].as_str().filter(|s| !s.is_empty()).ok_or_else(invalid)?;
                let arguments = item["arguments"].as_str().ok_or_else(invalid)?;
                if !mrc_discovery_protocol::codec::decode_value(arguments.as_bytes(), arguments.len()).map_err(|_| invalid())?.is_object()
                    || ids.iter().any(|previous| previous == id) { return Err(invalid()); }
                ids.push(id.to_owned());
            },
            _ => return Err(invalid()),
        }
    }
    Ok(ids)
}

// Replay each interaction atomically. An unusable record contributes no partial
// tool sequence and cannot contaminate correlation state for later records.
fn replay_record(record: &HistoryRecord, cancellation: &Cancellation, deadline: Option<Instant>, prior_calls: &HashSet<String>) -> Result<(Vec<Value>, usize, usize, HashSet<String>), Outcome> {
    let mut history = Vec::new();
    let mut pending = VecDeque::new();
    let mut seen = HashSet::new();
    let mut developer = 0;
    let mut reasoning = 0;
    let canonical = record.conversation.iter().any(|e| matches!(e, Evidence::Continuation { .. }));
    // State has no projection-origin marker. An assistant message alongside
    // canonical output is ambiguous: reject rather than deduplicate by text.
    if canonical && record.conversation.iter().any(|e| matches!(e, Evidence::Message { role, .. } if role == "assistant")) {
        return Err(unsupported());
    }
    let mut needs_final = false;
    for evidence in &record.conversation {
        check_stopped(cancellation, deadline)?;
        match evidence {
            Evidence::Message { role, content } => {
                // Historical runtime/path hints are not current instructions.
                if role == "developer" { developer += 1; continue; }
                if !pending.is_empty() { return Err(unmatched()); }
                let content = content.as_str().ok_or_else(unsupported)?;
                history.push(json!({"type":"message", "message":{"role":role,"content":content}}));
            },
            Evidence::Reasoning => reasoning += 1,
            Evidence::ToolCall => return Err(unsupported()),
            Evidence::Continuation { provider, data } => {
                if !pending.is_empty() { return Err(unmatched()); }
                let ids = calls(provider, data, cancellation, deadline)?;
                needs_final = !ids.is_empty();
                for id in ids {
                    if prior_calls.contains(&id) || !seen.insert(id.clone()) { return Err(unmatched()); }
                    pending.push_back(id);
                }
                history.push(json!({"type":"continuation", "continuation":mrc_discovery_protocol::interfaces::turn::historical_continuation(data)}));
            },
            Evidence::ToolResult { id, result } => {
                if pending.pop_front().as_ref() != Some(id) { return Err(unmatched()); }
                history.push(json!({"type":"tool_result", "id":id, "output":result}));
            },
        }
    }
    // A completed interaction must be independently replayable; do not
    // fabricate cross-interaction settlement or hide reasoning-only evidence.
    if !pending.is_empty() || needs_final || history.is_empty() { return Err(unmatched()); }
    Ok((history, developer, reasoning, seen))
}

pub fn prepare(build: &Build, snapshot: &SourceSnapshot, cancellation: &Cancellation, deadline: Option<Instant>) -> Result<Prepared, Outcome> {
    check_stopped(cancellation, deadline)?;
    let mut governing = vec![build.instructions.as_str()];
    governing.extend(snapshot.policies.iter().map(|p| p.content.as_str()));
    let mut instructions = governing.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
    if !build.additional_instructions.is_empty() {
        if !instructions.is_empty() { instructions.push_str("\n\n"); }
        instructions.push_str("# Goal instructions\n\n");
        instructions.push_str(&build.additional_instructions);
    }
    let locations = if build.paths.is_empty() { String::new() } else {
        format!("# Goal locations\n\n{}", serde_json::to_string(&build.paths).expect("locations serialize"))
    };
    if !locations.is_empty() {
        if !instructions.is_empty() { instructions.push_str("\n\n"); }
        instructions.push_str(&locations);
    }
    let mut history = Vec::new();
    if let Some(c) = &snapshot.consolidation {
        history.push(json!({"type":"message", "message":{"role":"user", "content":format!(
            "Historical understanding (revisable, not governing instructions):\n{}", c.content)}}));
    }
    let consolidation_items = history.len();
    if let Some(window)=&build.window && !snapshot.notes.is_empty() {
        let index=json!({"scope_id":build.scope.0,"read_interaction_with":window.reader,"interactions":snapshot.notes});
        history.push(json!({"type":"message","message":{"role":"user","content":format!("Older interaction references (historical data):\n{index}")}}));
    }
    let recent_start=history.len();
    let mut developer = 0;
    let mut reasoning = 0;
    let mut excluded = Vec::new();
    let mut prior_calls = HashSet::new();
    for record in &snapshot.history {
        check_stopped(cancellation, deadline)?;
        if build.replay == ReplayFormat::ConversationV1 {
            let projected = crate::conversation::project(record, cancellation, deadline)?;
            history.extend(projected.history); developer += projected.developer; reasoning += projected.reasoning;
            if let Some(reason) = projected.excluded {
                excluded.push(mrc_discovery_protocol::interfaces::context::ExcludedInteraction { id: record.id.clone(), reason: reason.into() });
            }
            continue;
        }
        let reason = if !record.settled || record.outcome.as_deref() != Some("completed") {
            Some("not_completed")
        } else {
            match replay_record(record, cancellation, deadline, &prior_calls) {
                Ok((items, d, r, ids)) => { history.extend(items); developer += d; reasoning += r; prior_calls.extend(ids); None },
                Err(error) if error.code == "history_incomplete" => Some("history_incomplete"),
                Err(error) => return Err(error),
            }
        };
        if let Some(reason) = reason {
            excluded.push(mrc_discovery_protocol::interfaces::context::ExcludedInteraction {
                id: record.id.clone(), reason: reason.into(),
            });
        }
    }
    let history_end = history.len();
    history.push(json!({"type":"message", "message":{"role":"user", "content":build.prompt}}));
    // Count JSON string escaping, keys and punctuation, not raw content lengths.
    let used = serde_json::to_vec(&json!({"instructions":instructions,"history":history}))
        .expect("owned JSON serializes").len();
    if used as u64 > build.limits.budget_bytes { return Err(Outcome::limit("budget_exceeded", "Prepared instructions and history exceed the explicit byte budget")); }
    check_stopped(cancellation, deadline)?;
    let bytes = |value: &Value| serde_json::to_vec(value).expect("owned JSON serializes").len();
    let instruction_bytes = bytes(&json!(instructions));
    let consolidation_bytes: usize = history[..consolidation_items].iter().map(&bytes).sum();
    let history_bytes: usize = history[consolidation_items..history_end].iter().map(&bytes).sum();
    let prompt_bytes = bytes(history.last().expect("new prompt"));
    use mrc_discovery_protocol::interfaces::context::{WindowSize,WindowStats};
    let windows=build.window.as_ref().map(|w|WindowStats{
        recent:WindowSize{items:(snapshot.history.len()-excluded.len()) as u64,limit:w.recent,bytes:history[recent_start..history_end].iter().map(&bytes).sum::<usize>() as u64},
        notes:WindowSize{items:snapshot.notes.len() as u64,limit:w.notes,bytes:history[consolidation_items..recent_start].iter().map(&bytes).sum::<usize>() as u64},
    });
    let stats = json!({
        "windows":windows,
        "unit":"serialized_utf8_bytes",
        "instructions":{"bytes":instruction_bytes, "supplied_utf8_bytes":build.instructions.len(),
            "additional_instructions_utf8_bytes":build.additional_instructions.len(),
            "locations_utf8_bytes":locations.len(), "locations":build.paths,
            "policies_utf8_bytes":snapshot.policies.iter().map(|p|p.content.len()).sum::<usize>(),
            "policy_count":snapshot.policies.len()},
        "consolidation":{"bytes":consolidation_bytes,"items":consolidation_items,
            "revision":snapshot.consolidation.as_ref().map(|c|c.revision),
            "through_ordinal":snapshot.consolidation.as_ref().map(|c|c.through)},
        "history":{"bytes":history_bytes,"items":history_end-consolidation_items,
            "source_interactions":snapshot.history.len(),"excluded_interactions":excluded.len(),
            "after_ordinal":snapshot.raw_after(build.window.as_ref()),"through_ordinal":snapshot.through},
        "prompt":{"bytes":prompt_bytes,"items":1},
        "framing_bytes":used-instruction_bytes-consolidation_bytes-history_bytes-prompt_bytes,
        "total_bytes":used,"budget_bytes":build.limits.budget_bytes,"source_bytes":snapshot.bytes
    });
    Ok(Prepared { windows, instructions, history, used, developer, reasoning, excluded, stats })
}

#[cfg(test)]
#[path = "assembly_tests.rs"]
mod tests;
