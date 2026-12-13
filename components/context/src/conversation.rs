//! Provider-independent projection of settled conversation. State retains all
//! evidence; Run's public settlement identifies the terminal answer. Never
//! interpret historical provider continuations to guess an answer.
use std::time::Instant;
use serde_json::{Value, json};
use mrc_wire_session::run;
use mrc_wire_provider::turn;
use mrc_discovery_protocol::validation::Validate;
use crate::{contract::Outcome, domain::{Evidence, HistoryRecord}, session::Cancellation};

pub struct Projection {
    pub facts_bytes:u64,
    pub history: Vec<Value>, pub developer: usize, pub reasoning: usize,
    pub excluded: Option<&'static str>,
}
fn unsupported() -> Outcome { Outcome::failed("history_unsupported", "Selected user input has no supported conversation representation") }
fn stopped(cancellation: &Cancellation, deadline: Option<Instant>) -> Result<(), Outcome> {
    if cancellation.requested() { return Err(Outcome::cancelled()); }
    if deadline.is_some_and(|end| Instant::now() >= end) { return Err(Outcome::limit("build_timeout", "Build deadline exceeded")); }
    Ok(())
}
fn message(role: &str, content: &str) -> Value {
    json!({"type":"message","message":{"role":role,"content":content}})
}
impl Projection {
    fn fact(&mut self, text:&str) {
        let item=message("user",text);
        self.facts_bytes+=serde_json::to_vec(&item["message"]).expect("historical marker").len() as u64;
        self.history.push(item);
    }
}
pub fn project(record: &HistoryRecord, recent:bool, cancellation: &Cancellation, deadline: Option<Instant>) -> Result<Projection, Outcome> {
    let mut projection = Projection { facts_bytes:0, history: Vec::new(), developer: 0, reasoning: 0, excluded: None };
    if !record.settled { projection.excluded = Some("not_completed"); return Ok(projection); }
    // Run records only invocation-specific items as State input, not the
    // supplied historical context. Initial items may also occur in receipts.
    let mut initial = Vec::new();
    if !record.input.is_null() {
        let entries: Vec<turn::Entry> = serde_json::from_value(record.input.clone()).map_err(|_| unsupported())?;
        for entry in entries {
            stopped(cancellation, deadline)?;
            entry.validate().map_err(|_| unsupported())?;
            if let turn::Entry::Message { message } = entry && matches!(message.role, turn::Role::User) {
                initial.push(message.content);
            }
        }
    }
    let mut received_users = Vec::new();
    for evidence in &record.conversation {
        stopped(cancellation, deadline)?;
        match evidence {
            Evidence::Message { role, content, steering_after_calls } if role == "user" => received_users.push((content.as_str().ok_or_else(unsupported)?.to_owned(),*steering_after_calls)),
            Evidence::Message { role, .. } if role == "developer" => projection.developer += 1,
            Evidence::Reasoning => projection.reasoning += 1,
            _ => (), // Retained execution evidence is deliberately not replayed.
        }
    }
    // Receipts begin with Run's submitted items. Skip only that exact prefix,
    // preserving intentional repeated messages later in this interaction.
    if !received_users.is_empty() && !initial.is_empty() {
        if !received_users.iter().take(initial.len()).map(|(text,_)|text).eq(initial.iter()) {return Err(unsupported());}
        received_users.drain(..initial.len());
    }
    let response=serde_json::from_value::<run::RecordedResponse>(record.response.clone()).ok()
        .filter(|r|r.validate().is_ok());
    if recent && (!initial.is_empty() || !received_users.is_empty()) {
        let mut facts=response.as_ref().map(|r|json!(r.interaction_facts())).unwrap_or_else(||json!({}));
        facts["interaction_id"]=json!(record.id);
        facts["ordinal"]=json!(record.ordinal);
        facts["created_at"]=json!(record.created_at);
        facts["outcome"]=json!(record.outcome);
        projection.fact(&format!("[MRC historical interaction facts] {facts}"));
    }
    if record.model_submitted && !initial.is_empty() {
        projection.history.push(message("user", "[MRC · The following task was submitted by a model.]"));
    }
    projection.history.extend(initial.iter().map(|text| message("user", text)));
    for (text,after) in received_users {
        if recent && let Some(n)=after {projection.fact(&format!("[MRC steering after {n} completed calls]"));}
        projection.history.push(message("user",&text));
    }
    if record.outcome.as_deref() == Some("completed") {
        if let Some(response) = response.filter(|r| r.summary.status == "final") {
            projection.history.push(message("assistant", &response.conversation_answer(record.history_note.as_deref()).expect("validated final answer")));
        } else {
            // Unsupported historical settlements remain evidence, not a guessed
            // final answer. Make the projection gap visible to callers and model.
            projection.excluded = Some("history_incomplete");
            if !projection.history.is_empty() { projection.history.push(message("user", "[Historical interaction: completed, but its terminal answer is unavailable in the supported recording contract.]")); }
        }
    } else {
        if !projection.history.is_empty() {
            let outcome = record.outcome.as_deref().unwrap_or("unknown");
            projection.history.push(message("user", &format!("[Historical interaction outcome: {outcome}. No completed assistant answer is included.]")));
        } else { projection.excluded = Some("not_completed"); }
    }
    stopped(cancellation, deadline)?;
    Ok(projection)
}
