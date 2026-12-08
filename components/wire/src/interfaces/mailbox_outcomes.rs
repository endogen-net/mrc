//! Correlated owner outcomes, separate from delivery/consumption receipts.
use super::*;

pub const MAX_RESPONSE_BYTES:usize=256*1024;
pub const MAX_RESPONSE_WAIT_MS:u16=1000;

#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LiveCorrelation {
 pub mailbox_id:Reference,
 pub instance_id:TraceId,
 pub submission_id:TraceId,
 pub interface:String,
 pub version:u32,
 pub operation:String,
}
impl Validate for LiveCorrelation {fn validate(&self)->Result<(),Invalid>{
 if !component_valid(&self.interface)||!crate::commands::identifier(&self.operation)||self.version==0{return Err(Invalid("invalid live correlation"));}
 Ok(())
}}

#[derive(Debug,Clone,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum LiveOutcome {
 Result{value:serde_json::Value},
 Failure{code:crate::message::ErrorCode,uncertain:bool,report_id:Option<TraceId>},
}
impl Validate for LiveOutcome {fn validate(&self)->Result<(),Invalid>{
 if serde_json::to_vec(self).map_err(|_|Invalid("invalid live outcome"))?.len()>MAX_RESPONSE_BYTES{return Err(Invalid("live outcome byte bound"));}
 Ok(())
}}

#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LiveObservation {
 pub correlation:LiveCorrelation,
 pub closed:bool,
 pub consumed:bool,
 /// False for receipt-only operations. True with no outcome means still unobserved.
 pub response_promised:bool,
 pub outcome:Option<LiveOutcome>,
}
impl Validate for LiveObservation {fn validate(&self)->Result<(),Invalid>{
 self.correlation.validate()?;
 if let Some(outcome)=&self.outcome {
  outcome.validate()?;
  if !self.consumed||!self.response_promised{return Err(Invalid("outcome without consumption or promise"));}
 }
 Ok(())
}}

impl LiveDescription {
 /// The live schema owns the promise, not the requester's choice of how long to wait.
 pub fn response_bound(&self,operation:&str)->Result<Option<usize>,Invalid>{
  let commands=self.commands()?;
  let command=commands.iter().find(|c|c.operation==operation).ok_or(Invalid("unexposed live operation"))?;
  match command.live_outcome()? {
   "receipt_only"=>Ok(None),
   "owner_reply"=>{
    self.response_schema(operation)?.ok_or(Invalid("missing live result schema"))?;
    let bound=self.max_response_bytes.ok_or(Invalid("missing live response bound"))?;
    if !(256..=MAX_RESPONSE_BYTES).contains(&bound){return Err(Invalid("invalid live response bound"));}
    Ok(Some(bound))
   },
   _=>Err(Invalid("invalid live outcome promise")),
  }
 }
 pub fn response_schema(&self,operation:&str)->Result<Option<serde_json::Value>,Invalid>{
  let Some(response)=&self.response else{return Ok(None);};
  let Some(mut schema)=response.get("x-mrc-operation-results").and_then(|r|r.get(operation)).cloned() else{return Ok(None);};
  if !schema.is_object(){return Err(Invalid("invalid live result schema"));}
  if let Some(defs)=response.get("$defs"){schema["$defs"]=defs.clone();}
  Ok(Some(schema))
 }
}
