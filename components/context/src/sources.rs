//! Public source payload validation and translation; no store access.
use std::time::Instant;
use serde_json::{Value, json};
use mrc_discovery_protocol::interfaces::state;
use crate::{contract::Outcome, dependency, domain::*, session::Cancellation};

pub struct Sources<'a> {
    output_targets: &'a [mrc_discovery_protocol::output::Target],
    trace_id: mrc_discovery_protocol::correlation::TraceId,
    limits: &'a BuildLimits,
    cancellation: &'a Cancellation,
    deadline: Option<Instant>,
    pub bytes: usize,
}
fn invalid() -> Outcome { Outcome::failed("source_protocol_invalid", "Dependency payload violates its public contract") }
impl<'a> Sources<'a> {
    pub fn new(limits: &'a BuildLimits, cancellation: &'a Cancellation, deadline: Option<Instant>, trace_id: mrc_discovery_protocol::correlation::TraceId, output_targets:&'a [mrc_discovery_protocol::output::Target]) -> Self {
        Self { trace_id, output_targets, limits, cancellation, deadline, bytes:0 }
    }
    pub fn check_stopped(&self) -> Result<(), Outcome> {
        if self.cancellation.requested() { return Err(Outcome::cancelled()); }
        if self.deadline.is_some_and(|end| Instant::now() >= end) { return Err(Outcome::limit("build_timeout", "Build deadline exceeded")); }
        Ok(())
    }
    fn query(&mut self, source: &Source, protocol: &str, operation: &str, input: Value) -> Result<Value, Outcome> {
        self.check_stopped()?;
        let remaining = self.limits.max_source_bytes as usize - self.bytes;
        if remaining == 0 { return Err(Outcome::limit("source_limit", "Aggregate dependency byte bound exhausted")); }
        let bound = if protocol == "mrc-state" { 128 * 1024 * 1024 } else { 16 * 1024 * 1024 };
        let (result, bytes) = dependency::exchange(source, protocol, operation, input, bound.min(remaining),
            crate::domain::deadline(self.limits.source_timeout_seconds), self.deadline, self.cancellation, self.trace_id, self.output_targets)?;
        self.bytes += bytes;
        Ok(result)
    }
    pub fn policy(&mut self, source: &Source, reference: &PinnedPolicy) -> Result<PolicyDocument, Outcome> {
        let result = self.query(source, "mrc-policy", "document_get",
            json!({"document_id":reference.document,"revision":reference.revision}))?;
        let product=mrc_discovery_protocol::interfaces::policy::document_result(result).map_err(|_|invalid())?;
        let doc=product.document;
        if doc.document_id!=reference.document || doc.revision as u64!=reference.revision {return Err(invalid());}
        Ok(PolicyDocument { reference:PinnedPolicy {document:reference.document.clone(),revision:reference.revision},content:doc.content })
    }
    pub fn current(&mut self, source: &Source, scope: &ScopeId) -> Result<Option<Consolidation>, Outcome> {
        // Understanding has aligned its public request/response to mrc-component.
        // No retry with its obsolete envelope is permitted.
        let result = self.query(source, "mrc-understanding", "current",
            json!({"scope_id":scope.0,"understanding_type":"consolidation"}))?;
        let product:mrc_discovery_protocol::interfaces::understanding::CurrentResult=serde_json::from_value(result).map_err(|_|invalid())?;
        let Some(record)=product.understanding else {return Ok(None)};
        let consolidation=Consolidation {id:record.id.0,scope:record.scope_id.0,revision:record.revision as u64,content:record.content.0,through:record.coverage.through_ordinal.0 as u64,boundary:record.coverage.through_interaction_id.map(|id|id.0)};
        if consolidation.scope!=scope.0 {return Err(Outcome::failed("coverage_invalid","Consolidation scope does not match the selected history"));}
        Ok(Some(consolidation))
    }
    pub fn check_boundary(&mut self,source:&Source,scope:&ScopeId,id:&str,ordinal:u64)->Result<bool,Outcome>{
        use mrc_discovery_protocol::interfaces::state::{InteractionInspectResult,Lifecycle};
        let value=self.query(source,"mrc-state","interaction_inspect",json!({"scope_id":scope.0,"interaction_id":id}))?;
        let row:InteractionInspectResult=serde_json::from_value(value).map_err(|_|invalid())?;
        let item=row.interaction;
        Ok(item.id==id && item.scope_id.as_ref()==Some(&scope.0) && item.ordinal==Some(ordinal as i64) && matches!(item.lifecycle,Lifecycle::Settled))
    }
    pub fn window(&mut self,source:&Source,scope:&ScopeId,after:u64,
        window:&mrc_discovery_protocol::interfaces::context::WindowRequest
    )->Result<mrc_discovery_protocol::interfaces::state::HistoryWindowResult,Outcome>{
        let value=self.query(source,"mrc-state","history_window",json!({
            "scope_id":scope.0,"after_ordinal":after,"recent":window.recent,"notes":window.notes}))?;
        let page:mrc_discovery_protocol::interfaces::state::HistoryWindowResult=serde_json::from_value(value).map_err(|_|invalid())?;
        let first=after.max(page.recent_after.saturating_sub(window.notes));
        if page.scope_id!=scope.0 || page.through_ordinal<after
            || page.recent_after!=after.max(page.through_ordinal.saturating_sub(window.recent))
            || page.notes.len() as u64!=page.recent_after-first
            || page.notes.iter().enumerate().any(|(i,n)| n.ordinal!=first+i as u64+1 || n.id.is_empty()){
            return Err(invalid());
        }
        Ok(page)
    }
    pub fn history(&mut self, source: &Source, scope: &ScopeId, after: u64, through: Option<u64>, conversation:bool) -> Result<HistoryPage, Outcome> {
        let mut input = json!({"scope_id":scope.0,"after_ordinal":after,"limit":self.limits.history_page_size,"include_evidence":false});
        if conversation { input["projection"]=json!("conversation_v1"); }
        if let Some(through) = through { input["through_ordinal"] = json!(through); }
        let result = self.query(source, "mrc-state", "history_read", input)?;
        let result=mrc_discovery_protocol::interfaces::state::history_result(result).map_err(|_|invalid())?;
        // Require the requested transfer in both directions: a full response
        // is not a silent fallback for an explicitly compact read.
        let expected=if conversation {state::HistoryProjection::ConversationV1}else{state::HistoryProjection::Full};
        if result.projection!=expected {return Err(invalid());}
        if result.scope_id!=scope.0 || result.entries.len() as u64>self.limits.history_page_size {return Err(invalid());}
        Ok(HistoryPage {entries:result.entries.into_iter().map(record).collect::<Result<_,_>>()?,
            through:result.through_ordinal as u64,next:result.next_after_ordinal.map(|n|n as u64)})
    }
}

// Wire has checked record shapes. Context decides which retained data is replayable.
fn record(value: mrc_discovery_protocol::interfaces::state::Interaction) -> Result<HistoryRecord, Outcome> {
    use mrc_discovery_protocol::interfaces::state::Lifecycle;
    let settled=matches!(value.lifecycle,Lifecycle::Settled);
    let outcome=if settled {
        if value.finalized_at.is_none() {return Err(invalid());}
        Some(serde_json::to_value(value.outcome.ok_or_else(invalid)?).map_err(|_|invalid())?
            .as_str().ok_or_else(invalid)?.to_owned())
    } else {None};
    let legacy=value.legacy.is_some();
    let conversation=if settled && !legacy {
        value.conversation.as_array().ok_or_else(invalid)?.iter().map(evidence).collect::<Result<_,_>>()?
    } else {Vec::new()};
    Ok(HistoryRecord {id:value.id,scope:value.scope_id.ok_or_else(invalid)?,
        ordinal:value.ordinal.ok_or_else(invalid)? as u64,settled,outcome,conversation,input:value.input,response:value.response,legacy})
}
fn evidence(value: &Value) -> Result<Evidence, Outcome> {
    use mrc_discovery_protocol::interfaces::state::{Content,Role};
    let item:Content=serde_json::from_value(value.clone()).map_err(|_|invalid())?;
    Ok(match item {
        Content::Message {role,content} => Evidence::Message {role:match role {
            Role::User=>"user",Role::Assistant=>"assistant",Role::Developer=>"developer",
        }.to_owned(),content},
        Content::Reasoning {..}=>Evidence::Reasoning,
        Content::ToolCall {..}=>Evidence::ToolCall,
        Content::ToolResult {call_id,result}=>Evidence::ToolResult {id:call_id,result},
        Content::Continuation {provider,data}=>Evidence::Continuation {provider,data},
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_evidence_is_separate_and_pending_conversation_is_not_replayed() {
        let value=json!({"actor":{"kind":"user"},"id":"interaction","scope_id":"scope","ordinal":1,"input":null,"execution":null,
            "lifecycle":"pending","outcome":null,"conversation":[{"kind":"message","role":"user","content":"new"}],
            "response":null,"legacy":null,"created_at":"now","finalized_at":null,
            "evidence":[{"source":"turn","data":{"product_valid":false,"stdout_bytes":8}}]});
        let pending=record(mrc_discovery_protocol::interfaces::state::interaction_result(json!({"interaction":value})).unwrap().interaction).unwrap_or_else(|_|panic!("valid pending receipt"));
        assert!(!pending.settled);assert!(pending.conversation.is_empty());
        let mut settled=value;
        settled["lifecycle"]=json!("settled");settled["outcome"]=json!("completed");settled["finalized_at"]=json!("now");
        let complete=record(mrc_discovery_protocol::interfaces::state::interaction_result(json!({"interaction":settled})).unwrap().interaction).unwrap_or_else(|_|panic!("valid completed receipt"));
        assert_eq!(complete.conversation.len(),1); // evidence never enters replay
    }
    #[test]
    fn provider_continuation_is_retained_structurally_not_reconstructed() {
        let data = json!({"provider":"openai", "version":1, "output":[
            {"type":"reasoning","encrypted_content":"opaque-required", "extra":{"future":[null,1]}}
        ], "provider_extra":"unchanged"});
        let item = json!({"kind":"continuation","provider":"openai","data":data});
        match evidence(&item).unwrap_or_else(|_| panic!("valid source evidence")) {
            Evidence::Continuation { provider, data:retained } => { assert_eq!(provider, "openai"); assert_eq!(retained, data); },
            _ => panic!("continuation changed kind"),
        }
        // Source retention is not provider-owned replay validation.
        let malformed = json!({"kind":"continuation","provider":"openai"});
        assert!(evidence(&malformed).is_err());
    }
}
