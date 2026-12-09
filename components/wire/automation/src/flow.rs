//! Explicit Queue-backed preparation/execution workflow. Shapes only.
use crate::{TraceId,validation::{Invalid,Validate}};
use serde::{Serialize,Deserialize};
use schemars::JsonSchema;
#[derive(Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step { pub item_id:TraceId }
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanInput { pub queue_id:String, pub session_id:String, pub steps:Vec<Step> }
impl Validate for PlanInput {
    fn validate(&self)->Result<(),Invalid>{
        super::state::identifier(&self.queue_id)?;
        super::state::identifier(&self.session_id)?;
        if self.steps.is_empty()||self.steps.len()>128{return Err(Invalid("Flow requires 1..128 ordered Queue items"));}
        for (i,s) in self.steps.iter().enumerate(){
            if self.steps[..i].iter().any(|p|p.item_id==s.item_id){return Err(Invalid("duplicate Flow item"));}
        }
        Ok(())
    }
}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanRef {pub id:TraceId}
impl Validate for PlanRef {fn validate(&self)->Result<(),Invalid>{Ok(())}}
/// The observed worker is the recovery generation guard, not a new execution ID.
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecoverInput {pub id:TraceId,pub expected_worker:TraceId}
impl Validate for RecoverInput {fn validate(&self)->Result<(),Invalid>{Ok(())}}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChildInput {pub plan:PlanRef,pub worker:TraceId,pub invocation:super::host::Invocation}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListInput {pub queue_id:Option<String>,pub after_id:Option<TraceId>}
impl Validate for ListInput {fn validate(&self)->Result<(),Invalid>{if let Some(id)=&self.queue_id {super::state::identifier(id)?;}Ok(())}}
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize,JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum PreparationOutcome {Ready,DecisionRequired}
/// Supportive material, not a verdict on implementation or a prediction of success.
#[derive(Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Preparation {pub outcome:PreparationOutcome,pub material:String}
impl Validate for Preparation {fn validate(&self)->Result<(),Invalid>{
    if self.material.trim().is_empty()||self.material.len()>4096{return Err(Invalid("preparation requires 1..4096 bytes of supporting material or decision details"));}Ok(())
}}
#[derive(Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Handoff {pub trace:TraceId,pub preparation:Preparation}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub database_path:String,
    pub worker_endpoint:super::invocation::Endpoint,
    pub runtime:super::tool_runtime::ClientConfig,
}
impl Validate for Config {fn validate(&self)->Result<(),Invalid>{
    super::invocation::absolute(&self.database_path)?;
    super::invocation::endpoint(&self.worker_endpoint)?;
    if self.worker_endpoint.ssh.is_some(){return Err(Invalid("Flow worker must be local to its configured store"));}
    self.runtime.validate()
}}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolConfig {pub runtime_gate:super::runtime_gate::Binding,pub flow:Config}
impl Validate for ToolConfig {fn validate(&self)->Result<(),Invalid>{self.runtime_gate.validate()?;self.flow.validate()}}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
pub fn tools()->Vec<crate::tools::Description>{
    [
        ("flow_create",crate::schemas::generated::<PlanInput>(),"Select and reserve ordered existing Queue item IDs for prepare/execute. Task prompts remain solely in Queue; no separate task definitions or acceptance criteria. Starts paused; does not execute work."),
        ("flow_start",crate::schemas::generated::<PlanRef>(),"Start sequential read-only preparation then execution as a Host activity. No verifier or correction loop. Completion records execution, not independent acceptance of correctness. Never retry uncertain admission."),
        ("flow_pause",crate::schemas::generated::<PlanRef>(),"Prevent further Flow submissions. Already dispatched interactions finish normally; no tool cancellation."),
        ("flow_continue",crate::schemas::generated::<PlanRef>(),"Continue a paused Flow. Known active interactions may be observed, never blindly replayed. A blocked or uncertain phase requires investigation."),
        ("flow_recover",crate::schemas::generated::<RecoverInput>(),"Mechanically reset a paused or blocked worker attempt and leave Flow paused. Supply expected_worker from status. Preserves completed progress and old references as history. Decision-required preparation resets to fresh preparation. No Host lookup or execution. Does not stop or certify settlement of an old child."),
        ("flow_status",crate::schemas::generated::<PlanRef>(),"Read Flow phase, current step, preparation material, completed steps, worker and interaction references. Queue tools inspect/edit remaining steps."),
        ("flow_list",crate::schemas::generated::<ListInput>(),"List at most 16 Flow definitions with an optional Queue filter and cursor."),
    ].into_iter().map(|(name,parameters,description)|crate::tools::Description{version:1,name:name.into(),description:description.into(),parameters,capture_directory:false,working_directory_config:None,host_session_config:None,runtime_target:Some("flow".into())}).collect()
}
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize,JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Phase {Prepare,Implement,CompleteStep,Completed}
/// Flow-owned facts on Output data/progress. No material bodies are broadcast.
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize,JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum ProgressEvent {Started,PhaseChanged,Dispatched,Prepared,StepFinished,Completed,Paused,Blocked,Interrupted}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Progress {
    pub flow_id:TraceId,pub queue_id:String,pub session_id:String,pub worker:TraceId,pub event:ProgressEvent,
    pub index:usize,pub total:usize,pub item_id:Option<TraceId>,pub phase:Phase,
    pub finished:usize,pub activity:Option<TraceId>,
    pub implementation:Option<TraceId>,pub preparation:Option<TraceId>,
    pub decision_required:bool,pub blocked:Option<String>,pub report_refs:Vec<String>,
}
#[derive(Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Job {pub trace:TraceId,pub invocation_id:Option<TraceId>}
#[derive(Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Finished {pub item_id:TraceId,pub implementation:TraceId,pub preparation:Handoff}
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize,JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum RecoveryState {NotNeeded,Ready,ReconciliationRequired}
#[derive(Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecoveredAttempt {
    pub worker:TraceId,pub index:usize,pub phase:Phase,
    pub blocked:Option<String>,pub job:Option<Job>,
    pub last_implementation:Option<TraceId>,pub preparation:Option<Handoff>,
    pub report_refs:Vec<String>,
}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub id:TraceId,pub queue_id:String,pub session_id:String,pub steps:Vec<Step>,pub index:usize,pub phase:Phase,
    pub launch_pending:bool,pub paused:bool,pub blocked:Option<String>,pub worker:Option<TraceId>,pub job:Option<Job>,
    pub last_implementation:Option<TraceId>,pub preparation:Option<Handoff>,
    pub finished:Vec<Finished>,pub report_refs:Vec<String>,
    pub recovered_attempts:Vec<RecoveredAttempt>,pub recovery:RecoveryState,
}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Page {pub plans:Vec<Status>,pub next_after:Option<TraceId>}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DescribedTools {pub tools:Vec<crate::tools::Description>}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FailureResult {
    pub result_complete:bool,pub report_id:Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub error:Option<crate::tools::OperationError>,
}
impl crate::validation::Validate for FailureResult {
    fn validate(&self)->Result<(),crate::validation::Invalid> {
        if self.result_complete {return Err(crate::validation::Invalid("failure result cannot be complete"));}
        if let Some(error)=&self.error {crate::validation::Validate::validate(error)?;}
        Ok(())
    }
}
impl Validate for Status {
    fn validate(&self)->Result<(),Invalid>{
        PlanInput{queue_id:self.queue_id.clone(),session_id:self.session_id.clone(),steps:self.steps.clone()}.validate()?;
        if self.index>self.steps.len()||self.finished.len()!=self.index||(self.phase==Phase::Completed)!=(self.index==self.steps.len())||self.report_refs.len()>16{return Err(Invalid("invalid Flow progress"));}
        if self.recovered_attempts.len()>16{return Err(Invalid("Flow recovery history bound exceeded"));}
        if self.blocked.as_ref().is_some_and(|s|s.len()>1024){return Err(Invalid("Flow blocker exceeds bound"));}
        for a in &self.recovered_attempts {
            if a.blocked.as_ref().is_some_and(|s|s.len()>1024){return Err(Invalid("Flow blocker exceeds bound"));}
            if a.index>=self.steps.len()||a.phase==Phase::Completed||a.report_refs.len()>16{return Err(Invalid("invalid recovered Flow attempt"));}
            if let Some(h)=&a.preparation{h.preparation.validate()?;}
            for r in &a.report_refs{crate::report::uuid(r)?;}
        }
        for r in &self.report_refs{crate::report::uuid(r)?;}
        if let Some(h)=&self.preparation{h.preparation.validate()?;}
        for (i,a) in self.finished.iter().enumerate(){
            a.preparation.preparation.validate()?;
            if a.item_id!=self.steps[i].item_id||a.preparation.preparation.outcome!=PreparationOutcome::Ready{return Err(Invalid("invalid finished Flow step"));}
        }
        if matches!(self.phase,Phase::Implement|Phase::CompleteStep)&&self.preparation.as_ref().is_none_or(|h|h.preparation.outcome!=PreparationOutcome::Ready){return Err(Invalid("Flow execution lacks ready preparation"));}
        if self.phase==Phase::CompleteStep&&self.last_implementation.is_none(){return Err(Invalid("Flow completion lacks execution reference"));}
        if let Some(j)=&self.job{if j.invocation_id.is_some_and(|id|id!=j.trace){return Err(Invalid("Flow interaction identity mismatch"));}}
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_and_session_are_explicit_but_references_are_id_only(){
        let id="12345678-1234-4234-8234-123456789abc";
        let decode=|v:serde_json::Value|crate::codec::decode_detailed::<PlanInput>(&serde_json::to_vec(&v).unwrap(),10000);
        assert!(decode(serde_json::json!({"queue_id":"queue","session_id":"session","steps":[{"item_id":id}]})).is_ok());
        assert!(decode(serde_json::json!({"queue_id":"queue","steps":[{"item_id":id}]})).is_err());
        assert!(decode(serde_json::json!({"session_id":"session","steps":[{"item_id":id}]})).is_err());
        assert!(decode(serde_json::json!({"queue_id":"queue","session_id":"","steps":[{"item_id":id}]})).is_err());
        crate::codec::decode_detailed::<PlanRef>(&serde_json::to_vec(&serde_json::json!({"id":id})).unwrap(),10000).unwrap();
        assert!(crate::codec::decode_detailed::<PlanRef>(&serde_json::to_vec(&serde_json::json!({"queue_id":"queue","id":id})).unwrap(),10000).is_err());
        crate::codec::decode_detailed::<ListInput>(b"{}",10000).unwrap();
        assert!(crate::codec::decode_detailed::<ListInput>(br#"{"queue_id":""}"#,10000).is_err());
    }
    #[test]
    fn preparation_is_strict_bounded_and_not_a_verdict(){
        for bad in [r#"{"outcome":"ready","material":""}"#,r#"{"outcome":"success","material":"ok"}"#,r#"{"outcome":"ready","material":"ok","success":true}"#,r#"{"outcome":"ready","outcome":"decision_required","material":"ok"}"#]{
            assert!(crate::codec::decode_detailed::<Preparation>(bad.as_bytes(),131072).is_err());
        }
        for outcome in ["ready","decision_required"] {
            crate::codec::decode_detailed::<Preparation>(format!(r#"{{"outcome":"{outcome}","material":"source references or question"}}"#).as_bytes(),131072).unwrap();
        }
        assert!(Preparation{outcome:PreparationOutcome::Ready,material:"x".repeat(4097)}.validate().is_err());
    }
    #[test]
    fn recovery_requires_observed_worker_and_has_no_force_or_start_flag(){
        let id="12345678-1234-4234-8234-123456789abc";
        let valid=serde_json::json!({"id":id,"expected_worker":id});
        serde_json::from_value::<RecoverInput>(valid.clone()).unwrap().validate().unwrap();
        let mut missing=valid.clone();missing.as_object_mut().unwrap().remove("expected_worker");
        assert!(serde_json::from_value::<RecoverInput>(missing).is_err());
        for field in ["force","start","database_path"] {
            let mut bad=valid.clone();bad[field]=serde_json::json!(true);
            assert!(serde_json::from_value::<RecoverInput>(bad).is_err());
        }
    }
    #[test]
    fn model_tools_cannot_request_internal_worker_or_inject_authority(){
        assert!(!tools().iter().any(|t|t.name=="flow_work"));
        assert!(tools().iter().all(|t|t.runtime_target.as_deref()==Some("flow")));
        assert!(serde_json::from_value::<PlanInput>(serde_json::json!({"queue_id":"queue","session_id":"session","steps":[],"actor":{"kind":"user"}})).is_err());
        assert!(PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:vec![]}.validate().is_err());
        let p:PlanInput=serde_json::from_value(serde_json::json!({"queue_id":"queue","session_id":"session","steps":[{"item_id":"12345678-1234-4234-8234-123456789abc"}]})).unwrap();
        p.validate().unwrap();
    }
}
