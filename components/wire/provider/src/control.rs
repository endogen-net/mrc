//! Live control shared by Run and Host.
use serde::{Deserialize, Serialize};
/// Explicit live operations; not arbitrary configuration patches or peer messages.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum RuntimeControl {
 /// Inspect all active entries in this exact Run, independently of dispatch.
 #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
 Scratch {},
 /// Park at the next dispatch boundary.
 #[schemars(extend("x-mrc-outcome" = "receipt_only"))]
 Pause{},
 /// Continue the live invocation at its parked boundary.
 #[schemars(extend("x-mrc-outcome" = "receipt_only"))]
 Resume{},
 /// Add user steering at Run's next control boundary. Consumption is not completion.
 #[schemars(extend("x-mrc-outcome" = "receipt_only", "x-mrc-text" = serde_json::json!({"positionals":["text"]}))) ]
 Steering{text:String},
 /// Select reasoning effort for a subsequent model invocation, not an in-flight request.
 #[schemars(extend("x-mrc-outcome" = "receipt_only", "x-mrc-text" = serde_json::json!({"positionals":["effort"]}))) ]
 SetReasoningEffort{effort:super::turn::Effort},
}
impl crate::validation::Validate for RuntimeControl {fn validate(&self)->Result<(),crate::validation::Invalid>{
 if let Self::Steering{text}=self {if text.trim().is_empty()||text.len()>1024*1024{return Err(crate::validation::Invalid("invalid steering"));}}
 Ok(())
}}
