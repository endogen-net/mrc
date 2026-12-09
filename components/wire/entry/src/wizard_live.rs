//! Wizard semantic controls; attachment and output cursors remain in wizard.rs.
use crate::validation::{Invalid,Validate};
use serde::{Serialize,Deserialize};
use serde_json::{Value,json};
pub const INTERFACE:&str="wizard-controls";
#[derive(Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Command {
    /// Queue input or steer the active Wizard interaction. Not completion of model work.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["text"]})))]
    Submit { text:String },
    /// Read prepared context only when no interaction or investigation is active.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    Context {},
    /// Reset conversation and provider replay while idle. Preserve journals, settings, tools and startup facts; no external rollback.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    Clear {},
    /// Request cancellation of current or pending interaction, keeping the Wizard available.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    Cancel {},
    /// Request Wizard shutdown and cancellation of active work. Receipt does not prove exit.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    Stop {},
}
impl Validate for Command {
    fn validate(&self)->std::result::Result<(),Invalid>{
        if let Self::Submit{text}=self {
            if text.trim().is_empty() || text.len()>super::mailbox::MAX_BYTES-4096 {return Err(Invalid("invalid Wizard input length"));}
        }
        Ok(())
    }
}
#[derive(Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Result {
    Queued {},
    SteeringQueued {},
    Context { text:String },
    Cleared {},
    CancellationRequested { active:bool, pending_removed:bool },
    StopRequested {},
}
impl Command {
    pub fn operation(&self)->&'static str { match self {Self::Submit{..}=>"submit",Self::Context {}=>"context",Self::Clear {}=>"clear",Self::Cancel {}=>"cancel",Self::Stop {}=>"stop"} }
    pub fn validate_result(&self,result:&Result)->std::result::Result<(),Invalid>{
        match (self,result) {
            (Self::Submit{..},Result::Queued {}|Result::SteeringQueued {})|(Self::Context {},Result::Context{..})|
            (Self::Clear {},Result::Cleared {})|(Self::Cancel {},Result::CancellationRequested{..})|(Self::Stop {},Result::StopRequested {})=>Ok(()),
            _=>Err(Invalid("Wizard result operation mismatch")),
        }
    }
}
pub fn description()->super::mailbox::LiveDescription {
    let schema=crate::schemas::generated::<Result>();
    let variants=schema["oneOf"].as_array().expect("Wizard results");
    let mut results=serde_json::Map::new();
    for (op,kinds) in [("submit",vec!["queued","steering_queued"]),("context",vec!["context"]),
        ("clear",vec!["cleared"]),("cancel",vec!["cancellation_requested"]),("stop",vec!["stop_requested"])] {
        results.insert(op.into(),json!({"oneOf":variants.iter().filter(|v|kinds.iter().any(|k|v["properties"]["type"]["const"]==*k)).cloned().collect::<Vec<_>>()}));
    }
    super::mailbox::LiveDescription {component:"wizard".into(),interface:INTERFACE.into(),version:1,
        schema:crate::schemas::generated::<Command>(),response:Some(json!({"x-mrc-operation-results":Value::Object(results)})),
        max_response_bytes:Some(super::mailbox::MAX_RESPONSE_BYTES)}
}
#[derive(Debug,Clone,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding { pub owner_socket:String, pub set_id:super::mailbox::Reference, pub instance_id:crate::TraceId, pub mailbox_id:super::mailbox::Reference }
impl Validate for Binding {fn validate(&self)->std::result::Result<(),Invalid>{super::runtime_gate::socket(self.owner_socket.as_ref())}}
