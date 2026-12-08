use crate::error::{Error,Result};
use serde::Serialize;
use serde_json::Value;
pub use mrc_discovery_protocol::interfaces::understanding::*;
pub struct Request { pub trace_id: mrc_discovery_protocol::correlation::TraceId, pub database_path: std::path::PathBuf, pub operation: Operation, pub output_targets:Vec<mrc_discovery_protocol::output::Target>,pub result_delivery:mrc_discovery_protocol::output::ResultDelivery }
impl Request { pub fn parse(raw: Value) -> Result<Self> {
 let request=mrc_discovery_protocol::interfaces::understanding::Request::parse(raw)?;
 Ok(Self { trace_id:request.trace_id, database_path:request.database_path, operation:request.operation, output_targets:request.output_targets,result_delivery:request.result_delivery })
} }
pub fn bounded(result: &impl Serialize) -> Result<()> {
    // Reserve space for the outcome envelope, safe error and escaped request ID.
    if serde_json::to_vec(result).expect("owned result serialization").len() > MAX_RESPONSE - 4096 {
        return Err(Error::new("response_limit", "result exceeds response bound; request a smaller page"));
    }
    Ok(())
}

// Entry records and discovery project these owner-defined codes/bounds.
pub const ERROR_CODES: &[&str] = &["invalid_request", "not_found", "conflict", "unsupported_database", "database_error", "cancelled", "response_limit", "input_read_failed", "signal_setup_failed", "output_delivery_failed", "transaction_unconfirmed", "database_close_failed", "rollback_unconfirmed", "revision_limit"];
pub fn execution() -> mrc_discovery_protocol::execution::ExecutionContract {
    use mrc_discovery_protocol::execution::{ExecutionContract, Exits, Records, Budgets};
    ExecutionContract { requests_per_process:1,
        exits:Exits { success:0, production_failure:1, input_rejection:2, delivery_failure:3 },
        messages:mrc_discovery_protocol::execution::ReportStream::new(),
        observations:Some(Records { schema:observation_schema(), max_record_bytes:4096, max_records:3, max_total_bytes:12291 }),
        budgets:Budgets { required_delivery_ms:5000, cleanup_ms:Some(1000), optional_connect_ms:0, optional_write_ms:200, optional_buffer_bytes:35651584+65536,
            lifecycle:serde_json::json!({"cancellation":"Poll input at 50ms; check before storage/commit. SQLite busy wait <=250ms. Atomic completed work keeps its outcome.",
                "partial_effects":"Failed acknowledgement does not prove rollback. Transaction/close uncertainty in owned error details. No retries.",
                "optional_delivery":"One immediate nonblocking connect per separately selected socket; no wait or retry; discard unavailable/partial publication."}) }
    }
}

pub fn observation_schema() -> serde_json::Value {
    mrc_discovery_protocol::schemas::component_observations(COMPONENT, serde_json::json!({"type":"object","additionalProperties":false,"properties":{
        "event":{"enum":["started","completed","failed","result_write_failed"]},
        "error_code":{"anyOf":[{"enum":ERROR_CODES},{"type":"null"}]}
    },"required":["event"]}))
}
