//! Interval scheduling contracts. Cron owns timing and duplicate-skipping policy.
use crate::{TraceId, validation::{Invalid, Validate}};
use serde::{Serialize, Deserialize};
use schemars::JsonSchema;
pub const VERSION: u8 = 2;
pub const MAX_REQUEST: usize = 1024 * 1024;
pub const MAX_RESPONSE: usize = 16 * 1024 * 1024;
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag="type", rename_all="snake_case", deny_unknown_fields)]
pub enum Schedule { Manual, Interval { seconds: u64 } }
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntrySpec {
    pub queue_id: String,
    pub submission: super::tool_runtime::SubmitInput,
    pub schedule: Schedule,
    pub enabled: bool,
    pub skip_if_queued: bool,
}
impl Validate for EntrySpec {
    fn validate(&self) -> Result<(), Invalid> {
        self.submission.validate()?;
        super::state::identifier(&self.queue_id)?;
        if let Schedule::Interval { seconds } = self.schedule {
            if !(1..=315_360_000).contains(&seconds) { return Err(Invalid("interval must be 1..315360000 seconds")); }
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Entry { pub id: TraceId, pub actor_id:String, pub spec: EntrySpec }
impl Validate for Entry { fn validate(&self)->Result<(),Invalid>{ super::state::identifier(&self.actor_id)?;self.spec.validate() } }
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag="operation", content="input", rename_all="snake_case", deny_unknown_fields)]
pub enum Command {
    Add(EntrySpec), Update { id: TraceId, spec: EntrySpec },
    List { queue_id: Option<String>, after_id: Option<TraceId> },
    Read { id: TraceId }, Delete { id: TraceId },
    Start { id: TraceId },
}
impl Command {
    pub fn is_write(&self)->bool { !matches!(self,Self::List{..}|Self::Read{..}) }
}
impl Validate for Command {
    fn validate(&self)->Result<(),Invalid>{
        match self { Self::Add(s)|Self::Update{spec:s,..}=>s.validate()?, Self::List{queue_id:Some(id),..}=>super::state::identifier(id)?, _=>{} }
        Ok(())
    }
}
#[derive(Serialize, Deserialize, JsonSchema)]
pub enum Protocol { #[serde(rename="mrc-cron")] Cron }
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request { pub protocol: Protocol, pub version: u8, pub request_id: TraceId, pub command: Command }
impl Validate for Request { fn validate(&self)->Result<(),Invalid>{
    if self.version!=VERSION { return Err(Invalid("unsupported cron version")); } self.command.validate()
}}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum TriggerDisposition { Enqueued, Skipped }
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag="type", rename_all="snake_case", deny_unknown_fields)]
pub enum Reply {
    Entry { entry: Entry }, Entries { entries: Vec<Entry>, next_after: Option<TraceId> },
    Deleted { id: TraceId },
    Triggered { id: TraceId, disposition: TriggerDisposition, invocation_id: Option<TraceId> },
    Error { code: crate::message::ErrorCode, effects_uncertain: bool, report_id: String },
}
impl Validate for Reply { fn validate(&self)->Result<(),Invalid>{
    match self {
        Self::Entry{entry}=>entry.validate()?,
        Self::Entries{entries,next_after}=>{
            if entries.len()>16 || next_after.is_some() && entries.last().map(|e|e.id)!=*next_after { return Err(Invalid("invalid cron page")); }
            for e in entries { e.validate()?; }
        },
        Self::Triggered{disposition,invocation_id,..}=>{
            if matches!(disposition,TriggerDisposition::Enqueued)!=invocation_id.is_some(){return Err(Invalid("invalid trigger receipt"));}
        },
        Self::Error{report_id,..}=>crate::report::uuid(report_id)?,_=>{}
    } Ok(())
}}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Response { pub protocol: Protocol, pub version: u8, pub request_id: TraceId, pub reply: Reply }
impl Validate for Response {fn validate(&self)->Result<(),Invalid>{
    if self.version!=VERSION{return Err(Invalid("unsupported cron response"));}self.reply.validate()
}}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig { pub socket_path: String, #[serde(default="client_timeout")] pub timeout_seconds:u64 }
fn client_timeout()->u64{130}
impl Validate for ClientConfig {fn validate(&self)->Result<(),Invalid>{super::runtime_gate::socket(self.socket_path.as_ref())?;if !(1..=180).contains(&self.timeout_seconds){return Err(Invalid("invalid cron client timeout"));}Ok(())}}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DaemonConfig {
    pub socket_path: String,
    pub database_path: String,
    pub runtime: super::tool_runtime::ClientConfig,
    #[serde(default)] pub output_targets: Vec<crate::output::Target>,
}
impl Validate for DaemonConfig {fn validate(&self)->Result<(),Invalid>{
    super::runtime_gate::socket(self.socket_path.as_ref())?;
    super::invocation::absolute(&self.database_path)?;
    if self.socket_path==self.database_path || std::path::Path::new(&self.socket_path).with_extension("lock")==std::path::Path::new(&self.database_path){return Err(Invalid("overlapping cron paths"));}
    crate::output::validate_targets(&self.output_targets)?;
    self.runtime.validate()
}}
/// Execute supplies runtime_gate from its trusted route selection; not model input.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolConfig { pub runtime_gate:super::runtime_gate::Binding, pub cron:ClientConfig }
impl Validate for ToolConfig {fn validate(&self)->Result<(),Invalid>{self.runtime_gate.validate()?;self.cron.validate()}}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn queue_is_explicit_references_are_id_only_and_list_is_optional(){
        let id="12345678-1234-4234-8234-123456789abc";
        let decode=|v:serde_json::Value|crate::codec::decode_detailed::<Command>(&serde_json::to_vec(&v).unwrap(),10000);
        for op in ["read","delete","start"]{
            assert!(decode(json!({"operation":op,"input":{"id":id}})).is_ok());
            assert!(decode(json!({"operation":op,"input":{"queue_id":"queue","id":id}})).is_err());
        }
        assert!(decode(json!({"operation":"list","input":{}})).is_ok());
        assert!(decode(json!({"operation":"list","input":{"queue_id":"queue"}})).is_ok());
        assert!(decode(json!({"operation":"add","input":{"submission":{"runtime":"test","prompt":"work"},"schedule":{"type":"manual"},"enabled":true,"skip_if_queued":true}})).is_err());
        assert_eq!(VERSION,2);
        assert!(crate::codec::decode_detailed::<Request>(&serde_json::to_vec(&json!({"protocol":"mrc-cron","version":1,"request_id":id,"command":{"operation":"list","input":{}}})).unwrap(),10000).is_err());
    }
    #[test]
    fn minimal_schedules_and_trusted_identity_boundary(){
        let good=json!({"queue_id":"queue","submission":{"runtime":"test","prompt":"work"},"schedule":{"type":"interval","seconds":60},"enabled":true,"skip_if_queued":true});
        serde_json::from_value::<EntrySpec>(good.clone()).unwrap().validate().unwrap();
        let mut bad=good.clone();bad["schedule"]["seconds"]=json!(0);assert!(serde_json::from_value::<EntrySpec>(bad).unwrap().validate().is_err());
        let mut bad=good.clone();bad["submission"]["actor"]=json!({"kind":"user"});assert!(serde_json::from_value::<EntrySpec>(bad).is_err());
        let mut bad=good;bad["schedule"]=json!({"type":"cron","expression":"* * * * *"});assert!(serde_json::from_value::<EntrySpec>(bad).is_err());
    }
}
