//! Required dependency control facts and references, never copied error bodies.
use protocol::message::ErrorOutcome;
#[cfg(feature="exchange")]
use serde_json::{Value,json};
pub struct Facts {pub outcome:Option<ErrorOutcome>,pub uncertain:bool,pub unstructured:bool}
impl Facts {pub fn matches_exit(&self,exit:Option<i32>)->bool{protocol::message::outcome_matches_exit(exit,self.outcome)}}
pub fn read(reports:&protocol::observation::ObservedReports,component:&str,request_id:&str,trace_id:protocol::TraceId)->Result<Facts,()> {
    use protocol::validation::Validate;
    reports.validate().map_err(|_|())?;
    if matches!(reports.retention_state,protocol::observation::RetentionState::Failed|protocol::observation::RetentionState::Unconfirmed){return Err(());}
    let terminal=&reports.terminal_summary;
    if terminal.as_ref().is_some_and(|t|t.component!=component||t.trace_id.is_some_and(|id|id!=trace_id)||t.request_id.as_deref().is_some_and(|id|id!=request_id)){return Err(());}
    Ok(Facts{outcome:terminal.as_ref().map(|t|t.outcome),uncertain:terminal.as_ref().is_some_and(|t|t.settlement.is_some()),unstructured:reports.reporting_state!=protocol::observation::ReportingState::Valid})
}
#[cfg(feature="exchange")]
pub fn evidence(cap:&crate::exchange::Captured,id:&str,facts:Option<&Facts>)->Value {
    json!({"request_id":id,"exit":cap.exit,"stdout_bytes":cap.stdout_bytes,"stdout_retained_bytes":cap.bytes.len(),
        "observation":cap.observed_reports,"interruption":cap.interruption.as_ref().map(|f|f.code),"records_valid":facts.is_some(),"product_valid":false})
}
#[derive(Debug,Default,Clone)]
pub struct Links {pub causes:Vec<String>,pub dependencies:Vec<protocol::report::ObservationRef>}
impl Links {
    pub fn observed(reports:&protocol::observation::ObservedReports)->Self {
        Self{causes:reports.terminal_summary.as_ref().map(|t|vec![t.report_id.clone()]).unwrap_or_default(),dependencies:vec![reports.observation_ref.clone()]}
    }
    pub fn merge(&mut self,other:Self){
        for id in other.causes{if !self.causes.contains(&id){self.causes.push(id);}}
        for reference in other.dependencies{if !self.dependencies.iter().any(|r|r.observation_id==reference.observation_id){self.dependencies.push(reference);}}
    }
}
