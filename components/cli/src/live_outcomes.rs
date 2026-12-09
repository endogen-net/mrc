//! Owner-result observation never performs another submission.
use super::*;
use protocol::{interfaces::mailbox as m, validation::Validate};

impl Commands {
 pub(super) fn correlation(&self,operation:&str,submission:TraceId)->m::LiveCorrelation{
  m::LiveCorrelation{mailbox_id:self.mailbox_id,instance_id:self.instance,submission_id:submission,interface:self.description.interface.clone(),version:self.description.version,operation:operation.into()}
 }
 pub(super) async fn outcome(&self,operation:&str,submission:TraceId,release:bool)->Result<Value,Failure>{
  let observation=self.observe(operation,submission,1000).await.map_err(|mut e|{
   e.uncertain=true;e.context("delivery","accepted").context("owner_outcome","unobserved")
  })?;
  self.finish_observation(operation,submission,release,observation).await
 }
 pub(super) async fn finish_observation(&self,operation:&str,submission:TraceId,release:bool,observation:m::LiveObservation)->Result<Value,Failure>{
  // Only a validated, correlated owner outcome can end retention. Failed
  // release does not erase the known outcome or justify replaying the action.
  if release && observation.outcome.is_some() {
   self.release_submission(operation,submission).await.map_err(|e|
    e.context("owner_outcome",&observation.outcome).context("outcome_release","unconfirmed"))?;
  }
  match observation.outcome {
   Some(m::LiveOutcome::Result{value})=>Ok(value),
   Some(m::LiveOutcome::Failure{code,uncertain,report_id})=>{
    let mut failure=Failure::new(code.as_str(),uncertain).context("live_correlation",observation.correlation);
    failure.causes=report_id.map(|id|vec![id.to_string()]).unwrap_or_default();Err(failure)
   },
   None=>Ok(serde_json::json!({"delivery":"accepted","terminal_result":"unobserved","observation":observation})),
  }
 }
 /// Explicit end of observation. Receipt-only delivery survives until consumed;
 /// owner replies must be terminal. No release during observation, and no retry.
 pub async fn release_submission(&self,operation:&str,submission:TraceId)->Result<(),Failure>{
  let correlation=self.correlation(operation,submission);
  let result=async {match &self.delivery {
   Delivery::Host(path)|Delivery::HostSet{socket:path,..}=>{
    let set_id=match &self.delivery{Delivery::HostSet{set_id,..}=>Some(*set_id),_=>None};
    match client::control(path,client::trace(),Command::LiveReleaseSubmission{set_id,correlation:correlation.clone()}).await?{
     Reply::Accepted{}=>Ok(()),_=>Err(Failure::new("dependency_error",true)),
    }
   },
   Delivery::Mailbox(path)=>match mailbox_exchange(path,m::Command::ReleaseSubmission{correlation:correlation.clone()},true).await?{
    m::Reply::Accepted=>Ok(()),_=>Err(Failure::new("dependency_error",true)),
   },
  }}.await;
  result.map_err(|e:Failure|e.context("live_correlation",correlation))
 }
 /// Repeatable, bounded, read-only observation, including after closure.
 pub async fn observe(&self,operation:&str,submission:TraceId,wait_ms:u16)->Result<m::LiveObservation,Failure>{
  let bound=self.description.response_bound(operation).map_err(|_|Failure::new("input_invalid",false))?;
  if wait_ms>m::MAX_RESPONSE_WAIT_MS{return Err(Failure::new("input_invalid",false));}
  let correlation=self.correlation(operation,submission);
  let result=async {
   let observation=match &self.delivery {
    Delivery::Host(path)|Delivery::HostSet{socket:path,..}=>{
     let set_id=match &self.delivery{Delivery::HostSet{set_id,..}=>Some(*set_id),_=>None};
     match client::control(path,client::trace(),Command::LiveObserve{set_id,correlation:correlation.clone(),wait_ms}).await?{
      Reply::LiveObservation{observation}=>observation,_=>return Err(Failure::new("dependency_error",true)),
     }
    },
    Delivery::Mailbox(path)=>match mailbox_exchange(path,m::Command::Observe{correlation:correlation.clone(),wait_ms},false).await?{
     m::Reply::Observation{observation}=>observation,_=>return Err(Failure::new("dependency_error",true)),
    },
   };
   observation.validate().map_err(|_|Failure::new("dependency_error",true))?;
   if observation.correlation!=correlation||observation.response_promised!=bound.is_some(){return Err(Failure::new("dependency_error",true));}
   if let Some(outcome)=&observation.outcome{
    if serde_json::to_vec(outcome).map_err(|_|Failure::new("dependency_error",true))?.len()>bound.ok_or_else(||Failure::new("dependency_error",true))?{return Err(Failure::new("dependency_error",true));}
    if let m::LiveOutcome::Result{value}=outcome{
     let schema=self.description.response_schema(operation).map_err(|_|Failure::new("dependency_error",true))?.expect("validated schema");
     jsonschema::validator_for(&schema).expect("validated schema").validate(value)
      .map_err(|e|Failure::new("dependency_error",true).context("location",e.instance_path.to_string()))?;
    }
   }
   Ok(observation)
  }.await;
  result.map_err(|e:Failure|e.context("live_correlation",correlation))
 }
}
