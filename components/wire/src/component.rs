//! One-request envelopes. Use codec::decode/encode for common structural checks.
//! Owners validate operation-specific input/config and host socket capacity
//! before operational effects.
use serde::{Deserialize, Serialize};


pub const VERSION: u8 = 1;
pub const REQUESTS_PER_PROCESS: u8 = 1;

pub const EXIT_SUCCESS: i32 = 0;
pub const EXIT_PRODUCTION_FAILURE: i32 = 1;
pub const EXIT_INPUT_REJECTION: i32 = 2;
pub const EXIT_DELIVERY_FAILURE: i32 = 3;

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub enum ComponentProtocol { #[serde(rename = "mrc-component")] Component }

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("x-mrc-invocation" = serde_json::json!(["invoke"]), "x-mrc-requests-per-process" = REQUESTS_PER_PROCESS))]
pub struct Request<I, C> {
    pub trace_id: crate::TraceId,
    pub protocol: ComponentProtocol,
    #[schemars(extend("const" = VERSION))]
    pub version: u8,
    #[schemars(length(min = 1))]
    pub operation: String,
    #[schemars(extend("type" = "object"))]
    pub input: I,
    #[schemars(extend("type" = "object"))]
    pub config: C,
    /// Exact live-instance consumer binding. Omission means no mailbox; this
    /// does not select a Host administration endpoint or grant capabilities.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub mailbox: Option<crate::interfaces::mailbox::Binding>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(length(min = 1), extend("x-mrc-max-bytes" = crate::message::MAX_REQUEST_ID_BYTES))]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(extend("maxItems" = crate::output::MAX_TARGETS))]
    pub output_targets: Vec<crate::output::Target>,
    #[serde(default, skip_serializing_if = "crate::output::ResultDelivery::is_stdout")]
    pub result_delivery: crate::output::ResultDelivery,
}

/// The same envelope may carry an owner-declared partial result on nonzero exit.
/// It contains no failure/status fields. Consumers must also check completion.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Product<R> {
    pub trace_id: crate::TraceId,
    pub protocol: ComponentProtocol,
    #[schemars(extend("const" = VERSION))]
    pub version: u8,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(length(min = 1), extend("x-mrc-max-bytes" = crate::message::MAX_REQUEST_ID_BYTES))]
    pub request_id: Option<String>,
    #[schemars(extend("type" = "object"))]
    pub result: R,
}
