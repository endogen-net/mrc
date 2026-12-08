//! Discovery metadata for aligned one-request execution. Pure wire data;
//! components provide their own schemas, codes and budgets from their definitions.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionContract {
    /// Aligned advertisements use 1; there is no multi-request mode.
    #[schemars(extend("const" = crate::component::REQUESTS_PER_PROCESS))]
    pub requests_per_process: u8,
    pub exits: Exits,
    pub messages: ReportStream,
    /// Absent when the component supports no observations.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub observations: Option<Records>,
    pub budgets: Budgets,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Exits {
    #[schemars(extend("const" = crate::component::EXIT_SUCCESS))]
    pub success: i32,
    #[schemars(extend("const" = crate::component::EXIT_PRODUCTION_FAILURE))]
    pub production_failure: i32,
    #[schemars(extend("const" = crate::component::EXIT_INPUT_REJECTION))]
    pub input_rejection: i32,
    #[schemars(extend("const" = crate::component::EXIT_DELIVERY_FAILURE))]
    pub delivery_failure: i32,
}

/// Error evidence is an unbounded sequence of bounded frames, never a bounded
/// diagnostic record collection. Frame sizes include the terminating LF.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportStream {
    pub schema:Value,
    #[schemars(extend("const"=true))] pub streaming:bool,
    #[schemars(extend("const"=crate::report::FRAME_BYTES))] pub max_frame_bytes:usize,
    #[schemars(extend("const"=crate::report::CHUNK_BYTES))] pub max_evidence_chunk_bytes:usize,
}
impl ReportStream {
    pub fn new()->Self {Self{schema:crate::report::schema(),streaming:true,max_frame_bytes:crate::report::FRAME_BYTES,max_evidence_chunk_bytes:crate::report::CHUNK_BYTES}}
}
impl Default for ReportStream {fn default()->Self{Self::new()}}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Records {
    /// Complete owner-defined schema, including owned code/detail definitions.
    #[schemars(extend("type" = "object"))]
    pub schema: Value,
    /// Serialized UTF-8 bytes excluding LF.
    #[schemars(range(min = 1))]
    pub max_record_bytes: u64,
    #[schemars(range(min = 1))]
    pub max_records: u64,
    /// Aggregate serialized bytes including LF.
    #[schemars(range(min = 1))]
    pub max_total_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Budgets {
    #[schemars(range(min = 1))]
    pub required_delivery_ms: u64,
    /// Declared cleanup deadline. Omission means no guaranteed time bound;
    /// the owning lifecycle contract still describes required cleanup and settlement.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable, range(min = 1))]
    pub cleanup_ms: Option<u64>,
    /// Zero means a direct nonblocking attempt with no wait.
    pub optional_connect_ms: u64,
    /// Zero means a direct nonblocking attempt with no wait.
    pub optional_write_ms: u64,
    #[schemars(range(min = 1))]
    pub optional_buffer_bytes: u64,
    /// Component-owned cancellation/limit/partial-effect semantics.
    #[schemars(extend("type" = "object"))]
    pub lifecycle: Value,
}
