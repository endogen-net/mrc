//! Structured Setup boundary failures.
use serde_json::{Value,json};
#[derive(Debug,Clone)]
pub struct Failure {pub code:String,pub uncertain:bool,pub facts:serde_json::Map<String,Value>,pub prior:Vec<Failure>,pub causes:Vec<String>,pub dependencies:Vec<protocol::report::ObservationRef>}
impl std::fmt::Display for Failure{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str(&self.code)}}
impl std::error::Error for Failure{}
impl Failure {
 pub fn process(failure:crate::process::Failure)->Self{let mut result=Self::new("dependency_error",failure.uncertain);result.causes=failure.causes;result.dependencies=failure.dependencies;result}

 pub fn new(code:&str,uncertain:bool)->Self{Self{code:code.into(),uncertain,facts:Default::default(),prior:Vec::new(),causes:Vec::new(),dependencies:Vec::new()}}
 pub fn native(mut self,error:&(dyn std::error::Error+'static))->Self{self.facts.extend(mrc_reporting::native_facts(error));self}
 pub fn context(mut self,name:&str,value:impl serde::Serialize)->Self{self.facts.insert(name.into(),serde_json::to_value(value).expect("owned context"));self}
 pub fn caused_by(mut self,prior:Self)->Self{self.prior.push(prior);self}
 pub fn observed(mut self,observed:&protocol::observation::ObservedReports)->Self{self.dependencies.push(observed.observation_ref.clone());if let Some(t)=&observed.terminal_summary{self.causes.push(t.report_id.clone());}self}
 pub fn emit(&self,context:&mrc_reporting::Context,outcome:Option<protocol::message::ErrorOutcome>)->std::io::Result<mrc_reporting::ReportWriter>{
  let mut causes=self.causes.clone();for error in &self.prior{causes.push(error.emit(context,None)?.id().into());}
  let mut header=context.header(protocol::report::Level::Error,if outcome.is_some(){protocol::report::Disposition::Terminal}else{protocol::report::Disposition::Observation},&self.code,"Setup operation could not complete",self.facts.clone())?;
  header.outcome=outcome;header.settlement=(self.uncertain&&outcome.is_some()).then_some(protocol::message::Settlement::Uncertain);if self.uncertain&&outcome.is_none(){header.facts.insert("effects_uncertain".into(),json!(true));}
  header.causes=(!causes.is_empty()).then_some(causes);header.dependencies=(!self.dependencies.is_empty()).then_some(self.dependencies.clone());context.emit(header)
 }
}
