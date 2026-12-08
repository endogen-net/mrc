//! Bounded observer return values. Original evidence stays at its source boundary.
use serde::{Serialize,Deserialize};
use crate::{report::{ObservationRef,Disposition},message::{ErrorOutcome,Settlement},validation::{Validate,Invalid}};
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum ReportingState{Valid,Malformed,Incomplete,Unavailable}
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum RetentionState{Disabled,NotRequired,Pending,Durable,Failed,Unconfirmed}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("allOf"=serde_json::json!([{"if":{"required":["settlement"]},"then":{"properties":{"outcome":{"enum":["failed","delivery_failed"]}}}}])))]
pub struct TerminalSummary {
 #[schemars(with="crate::TraceId")]pub report_id:String,
 #[schemars(with="crate::TraceId")]pub instance_id:String,
 #[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]pub component:String,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub trace_id:Option<crate::TraceId>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]#[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]pub request_id:Option<String>,
 #[schemars(length(min=1,max=256),regex(pattern="^[a-z][a-z0-9_]*$"))]pub code:String,pub outcome:ErrorOutcome,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub settlement:Option<Settlement>,
}
impl Validate for TerminalSummary{fn validate(&self)->Result<(),Invalid>{
 crate::report::uuid(&self.report_id)?;crate::report::uuid(&self.instance_id)?;
 crate::report::bounded(&self.component,256)?;crate::report::owner_code(&self.code)?;
 if let Some(id)=&self.request_id{crate::report::bounded(id,256)?;}
 if self.settlement.is_some()&&!matches!(self.outcome,ErrorOutcome::Failed|ErrorOutcome::DeliveryFailed){return Err(Invalid("invalid uncertain terminal outcome"));}Ok(())
}}
impl TerminalSummary {pub fn from_report(r:&crate::report::Report)->Option<Self>{if r.disposition!=Disposition::Terminal{return None;}Some(Self{report_id:r.report_id.clone(),instance_id:r.instance_id.clone(),component:r.component.clone(),trace_id:r.trace_id,request_id:r.request_id.clone(),code:r.code.clone(),outcome:r.outcome?,settlement:r.settlement})}}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservedReports {
 pub observation_ref:ObservationRef,#[schemars(length(max=16),extend("uniqueItems"=true))]pub report_refs:Vec<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub terminal_summary:Option<TerminalSummary>,
 pub reporting_state:ReportingState,pub retention_state:RetentionState,
 pub observed_bytes:u64,pub acknowledged_bytes:u64,
}
impl Validate for ObservedReports{fn validate(&self)->Result<(),Invalid>{
 self.observation_ref.validate()?;if self.report_refs.len()>16||self.acknowledged_bytes>self.observed_bytes{return Err(Invalid("invalid observation summary"));}
 let mut seen=std::collections::HashSet::new();for id in &self.report_refs{crate::report::uuid(id)?;if !seen.insert(id){return Err(Invalid("duplicate report reference"));}}
 if let Some(t)=&self.terminal_summary{t.validate()?;}
 Ok(())
}}

impl ObservedReports {
 /// Common terminal control validation. Observations do not imply failure.
 pub fn terminal_for(&self,component:&str,trace:crate::TraceId,request:Option<&str>,exit:Option<i32>)->Result<Option<&TerminalSummary>,Invalid> {
  self.validate()?;
  if matches!(self.retention_state,RetentionState::Failed|RetentionState::Unconfirmed){return Err(Invalid("required Error retention failed"));}
  if self.reporting_state!=ReportingState::Valid {return Err(Invalid("dependency reporting incomplete or malformed"));}
  if let Some(t)=&self.terminal_summary {
   if t.component!=component || t.trace_id.is_some_and(|id|id!=trace) || t.request_id.as_deref().is_some_and(|id|Some(id)!=request) || !crate::message::outcome_matches_exit(exit,Some(t.outcome)) {return Err(Invalid("dependency terminal correlation or exit mismatch"));}
  }
  if self.terminal_summary.is_none()&&exit!=Some(0){return Err(Invalid("dependency terminated without terminal report"));}
  Ok(self.terminal_summary.as_ref())
 }
}
