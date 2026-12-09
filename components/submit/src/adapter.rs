//! This executable's dependency boundary. No sibling implementation imports.
use protocol::{TraceId, interfaces::invocation::Endpoint, validation::Validate};
use serde::{Serialize,de::DeserializeOwned};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use crate::process::{self,Launch};
#[derive(Debug)]
pub struct Failure {pub facts:serde_json::Map<String,Value>,pub code:String,pub uncertain:bool,pub delivery_failed:bool,pub causes:Vec<String>,pub dependencies:Vec<protocol::report::ObservationRef>,pub details:Option<Value>}
impl Failure {pub fn new(code:&'static str)->Self{Self{facts:Default::default(),code:code.into(),uncertain:false,delivery_failed:false,causes:Vec::new(),dependencies:Vec::new(),details:None}} pub fn uncertain(code:&'static str)->Self{Self{facts:Default::default(),code:code.into(),uncertain:true,delivery_failed:false,causes:Vec::new(),dependencies:Vec::new(),details:None}}}
impl Failure {
 /// Owner-selected explanation only; never include request/configuration dumps.
 pub fn invalid(phase:&'static str,field:&'static str,reason:&'static str)->Self{
  let mut failure=Self::new("input_invalid").at(phase);
  failure.facts.insert("field".into(),field.into());
  failure.facts.insert("reason".into(),reason.into());
  failure
 }
 pub fn native(mut self,error:&(dyn std::error::Error+'static))->Self{self.facts.extend(mrc_reporting::native_facts(error));self}
 pub fn at(mut self,phase:&str)->Self{self.facts.insert("phase".into(),phase.into());self}
}
pub async fn call<R:DeserializeOwned+Serialize+Validate>(endpoint:&Endpoint,owner:&str,request:Value,limit:usize,seconds:u64,cwd:Option<&str>,cancel:&CancellationToken,retention:&mrc_invocation::observation::RetentionSelection)->Result<R,Failure>{
 let trace:TraceId=serde_json::from_value(request["trace_id"].clone()).expect("owned trace");
 let mut request=request;request["request_id"]=mrc_reporting::fresh_id().into();
 let id=request.get("request_id").and_then(Value::as_str);
 let context=mrc_reporting::Reporter::new("mrc-submit",env!("CARGO_PKG_VERSION")).context(Some(trace),None,None);
 let mut bytes=zeroize::Zeroizing::new(serde_json::to_vec(&request).map_err(|error|Failure::invalid("dependency_request","request","The dependency request could not be serialized").native(&error))?);
 if bytes.len()>20*1024*1024{return Err(Failure::new("input_limit"));}bytes.push(b'\n');
 let stop=cancel.child_token();let mut product=None;
 let observed={
 let operation=process::invoke(Launch{retention,ssh:endpoint.ssh.as_ref(), command:&endpoint.command,args:&endpoint.args,cwd:cwd.map(std::path::Path::new),input:&bytes,frame_limit:limit,output_limit:limit+1},&stop,|line,reference|{
  if product.is_some(){return Err("multiple dependency products");}
  let value:protocol::component::Product<R>=protocol::codec::decode_detailed(line,limit).map_err(|error|{
   let _=context.rejected_product(reference.clone(),&error,(owner!="mrc-auth").then_some((line,protocol::report::EndedBy::Eof)));"invalid dependency product"
  })?;
  if value.trace_id!=trace||value.request_id.as_deref()!=id{
   let error=protocol::codec::DecodeError::Validation(protocol::validation::Invalid("dependency correlation mismatch"));
   let _=context.rejected_product(reference.clone(),&error,(owner!="mrc-auth").then_some((line,protocol::report::EndedBy::Eof)));return Err("dependency correlation mismatch");
  }
  product=Some(value.result);Ok(())
 });
 tokio::pin!(operation);
 tokio::select!{biased;r=&mut operation=>r,_=tokio::time::sleep(std::time::Duration::from_secs(seconds)),if seconds>0=>{stop.cancel();operation.await}}.map_err(|f|Failure{facts:Default::default(),code:"dependency_error".into(),uncertain:f.uncertain,delivery_failed:false,causes:f.causes,dependencies:f.dependencies,details:None})?
 };
 let summary=observed.observed_reports;
 let terminal=summary.terminal_for(owner,trace,id,observed.exit.code());
 let uncertain=observed.error.is_some()||terminal.is_err()||terminal.as_ref().ok().and_then(|t|*t).is_some_and(|t|t.settlement.is_some());
 if observed.exit.success()&&terminal.is_ok()&&!observed.cancellation_requested&&observed.error.is_none(){return product.ok_or_else(||Failure::new("dependency_error"));}
 let code=if cancel.is_cancelled(){"cancelled".into()}else if observed.error.is_none(){terminal.as_ref().ok().and_then(|t|*t).map(|t|t.code.clone()).unwrap_or_else(||"dependency_error".into())}else{"dependency_error".into()};
 let causes=summary.terminal_summary.as_ref().map(|t|vec![t.report_id.clone()]).unwrap_or_default();
 Err(Failure{facts:Default::default(),code,uncertain,delivery_failed:false,causes,dependencies:vec![summary.observation_ref],details:None})
}
pub fn envelope(targets:&[protocol::output::Target],trace:TraceId,id:Option<&str>,operation:&str,input:impl Serialize,config:impl Serialize)->Value {
 let mut value=serde_json::json!({"protocol":"mrc-component","version":1,"trace_id":trace,"operation":operation,"output_targets":targets,"input":input,"config":config});
 if let Some(id)=id{value["request_id"]=id.into();}value
}
