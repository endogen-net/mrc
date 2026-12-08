//! Submit's explicit preparation of queued edits, continuation and stop input.
use serde::{Serialize,Deserialize};
use crate::validation::{Validate,Invalid};
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="action",rename_all="snake_case",deny_unknown_fields)]
pub enum Action { Start{session_id:String}, Stop{}, Edit{number:i64,prompt:String}, Delete{number:i64,#[serde(default)] session_id:Option<String>} }
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {pub queue_id:String,pub action:Action}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub host_socket_path:std::path::PathBuf,pub timeout_seconds:u64}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(transparent)]
pub struct Request(pub crate::component::Request<Input,Config>);
impl Validate for Request {fn validate(&self)->Result<(),Invalid>{
 self.0.validate()?;
 if self.0.operation!="queue"{return Err(Invalid("unsupported queue preparation"));}
 super::state::identifier(&self.0.input.queue_id)?;
 super::runtime_gate::socket(&self.0.config.host_socket_path)?;
 if !(1..=300).contains(&self.0.config.timeout_seconds){return Err(Invalid("invalid queue preparation deadline"));}
 match &self.0.input.action {
  Action::Edit{number,prompt}=>if *number<1||prompt.trim().is_empty()||prompt.len()>super::submit::MAX_PROMPT{return Err(Invalid("invalid queued edit"));},
  Action::Delete{number,session_id}=>{if *number<1{return Err(Invalid("invalid queued number"));}if let Some(id)=session_id{super::state::identifier(id)?;}},
  Action::Start{session_id}=>super::state::identifier(session_id)?,_=>(),
 }Ok(())
}}
