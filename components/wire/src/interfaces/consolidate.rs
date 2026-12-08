//! Explicit synthesis and guarded publication. Context remains read-only.
use serde::{Serialize,Deserialize};
use crate::validation::{Invalid,Validate};
use super::{context,submit,run,invocation::{Endpoint,endpoint,absolute}};
pub const MAX_INPUT:usize=20*1024*1024;
pub const MAX_OUTPUT:usize=32*1024*1024;
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {pub scope_id:String,pub instructions:String,#[serde(default)] pub paths:Vec<crate::location::Location>}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub context:submit::ContextSelection,pub run_endpoint:Endpoint,pub credentials:run::CredentialSelection,pub execution:run::ExecutionConfig,pub cwd:Option<String>,}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(transparent)]
pub struct Request(pub crate::component::Request<Input,Config>);
impl Validate for Request {fn validate(&self)->Result<(),Invalid>{
 self.0.validate()?;if self.0.operation!="consolidate"{return Err(Invalid("unsupported consolidation operation"));}
 super::state::identifier(&self.0.input.scope_id)?;
 crate::location::validate_locations(&self.0.input.paths)?;
 if self.0.input.instructions.len()>65536 || self.0.config.context.config.understanding.is_none(){return Err(Invalid("consolidation requires selected Understanding"));}
 endpoint(&self.0.config.context.endpoint)?;endpoint(&self.0.config.run_endpoint)?;
 if let Some(cwd)=&self.0.config.cwd{absolute(cwd)?;}
 self.0.config.context.config.validate()?;
 for policy in &self.0.config.context.policies{policy.validate()?;}
 if !self.0.config.context.policies.is_empty()&&self.0.config.context.config.policy.is_none(){return Err(Invalid("policies require selected source"));}
 self.0.config.credentials.validate()?;run::validate_execution(&self.0.config.execution)?;Ok(())
}}
pub fn request_schema()->serde_json::Value{{let mut schema=crate::schemas::generated::<Request>();schema["properties"]["operation"]=serde_json::json!({"enum":["consolidate"]});schema}}
pub fn response_schema()->serde_json::Value{crate::schemas::generated::<Product>()}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResultData {
 pub understanding:super::understanding::Record,
 #[schemars(pattern("^[0-9a-f]{32}$"))] pub run_id:String,
 pub sources:context::Sources,
 pub budget:context::Budget,
}
impl crate::validation::Validate for ResultData {
 fn validate(&self)->Result<(),Invalid> {
  if self.run_id.len()!=32 || !self.run_id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase())
   || !context::valid_sources(&self.sources) || !context::valid_budget(&self.budget)
   || self.understanding.revision as u64!=self.sources.consolidation.as_ref().map_or(1,|c|c.revision+1)
   || self.sources.history.after_ordinal!=self.sources.consolidation.as_ref().map_or(0,|c|c.coverage.through_ordinal)
   || self.sources.history.through_ordinal<self.sources.history.after_ordinal
   || self.sources.history.interactions.len() as u64!=self.sources.history.through_ordinal-self.sources.history.after_ordinal
   || self.sources.history.interactions.iter().enumerate().any(|(i,r)|r.ordinal!=self.sources.history.after_ordinal+i as u64+1)
   || self.understanding.coverage.through_interaction_id.as_ref().map(|id|&id.0)!=self.sources.history.interactions.last().map(|r|&r.id)
       .or_else(||self.sources.consolidation.as_ref().and_then(|c|c.coverage.through_interaction_id.as_ref()))
   || self.understanding.scope_id.0!=self.sources.scope_id
   || self.understanding.coverage.through_ordinal.0 as u64!=self.sources.history.through_ordinal {
   return Err(Invalid("invalid consolidation product"));
  }
  Ok(())
 }
}

pub type Product=crate::component::Product<ResultData>;
