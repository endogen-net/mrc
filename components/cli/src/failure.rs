#[derive(Debug)]
pub struct Failure {
 pub connection:Option<crate::connection::Service>,
 pub code:String,pub uncertain:bool,
 pub message:Option<String>,
 pub prior:Vec<Failure>,pub facts:serde_json::Map<String,serde_json::Value>,pub causes:Vec<String>,pub dependencies:Vec<protocol::report::ObservationRef>,
 /// Validated dependency outcome for caller-owned control flow; not a CLI error code.
 pub(crate) dependency_terminal:Option<protocol::observation::TerminalSummary>,
}
impl Failure {
 pub fn goal_not_found(&self)->bool{!self.uncertain && self.dependency_terminal.as_ref().is_some_and(|t|t.component=="mrc-goal" && t.code=="not_found")}
 pub fn process(failure:crate::process::Failure)->Self{let mut result=Self::new("dependency_error",failure.uncertain);result.causes=failure.causes;result.dependencies=failure.dependencies;result}

 pub fn new(code:&str,uncertain:bool)->Self{Self{connection:None,code:code.into(),uncertain,message:None,prior:Vec::new(),facts:Default::default(),causes:Vec::new(),dependencies:Vec::new(),dependency_terminal:None}}
 pub fn message(mut self,message:impl Into<String>)->Self{self.message=Some(message.into());self}
 pub fn native(mut self,error:std::io::Error)->Self{self.facts.extend(mrc_reporting::io_facts(&error));self}
 pub fn native_error(mut self,error:&(dyn std::error::Error+'static))->Self{self.facts.extend(mrc_reporting::native_facts(error));self}
 pub fn caused_by(mut self,error:Failure)->Self{self.prior.push(error);self}
 pub fn emit(&self,context:&mrc_reporting::Context,outcome:Option<protocol::message::ErrorOutcome>)->std::io::Result<String>{
  let mut causes=self.causes.clone();for prior in &self.prior{causes.push(prior.emit(context,None)?);}
  let mut header=context.header(protocol::report::Level::Error,if outcome.is_some(){protocol::report::Disposition::Terminal}else{protocol::report::Disposition::Observation},&self.code,self.message.as_deref().unwrap_or("Client operation did not complete"),self.facts.clone())?;
  header.outcome=outcome;header.settlement=(self.uncertain&&outcome.is_some()).then_some(protocol::message::Settlement::Uncertain);
  if outcome.is_none()&&self.uncertain{header.facts.insert("effects_uncertain".into(),true.into());}
  header.causes=(!causes.is_empty()).then_some(causes);header.dependencies=(!self.dependencies.is_empty()).then(||self.dependencies.clone());Ok(context.emit(header)?.id().into())
 }
 pub fn observation(&self){let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(None,None,None);let _=self.emit(&context,None);}
 pub fn context(mut self,name:&str,value:impl serde::Serialize)->Self{self.facts.insert(name.into(),serde_json::to_value(value).expect("owned context"));self}
 pub fn observed(mut self,observed:&protocol::observation::ObservedReports)->Self {
  self.dependencies.push(observed.observation_ref.clone());if let Some(t)=&observed.terminal_summary{self.causes.push(t.report_id.clone());}self
 }
 pub fn report(self,outcome:protocol::message::ErrorOutcome)->i32 {
  let result=(||->std::io::Result<()>{
   let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(None,None,None);
   self.emit(&context,Some(outcome))?;Ok(())
  })();
  if result.is_err()||mrc_reporting::delivery_failed()||outcome==protocol::message::ErrorOutcome::DeliveryFailed{3}else if outcome==protocol::message::ErrorOutcome::Rejected{2}else{1}
 }
}
