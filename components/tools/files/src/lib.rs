//! Core filesystem operations; no transport or sibling implementation dependencies.
pub mod filesystem;
pub mod patch;
pub mod discovery;
pub mod error;
pub mod session;
mod records;
mod observation;
mod output;

pub mod publication;

/// Execute a validated Files invocation in-process, without a socket or sibling binary.
/// Uses the same admission, operation outcomes and reporting as the standalone entry.
pub fn invoke(value: serde_json::Value, stop: &dyn Fn() -> bool) -> error::Result<serde_json::Value> {
    invoke_with_reporting(value, stop, None)
}

/// Select the caller-owned report sink for an embedded invocation.
pub fn invoke_with_reporting(value: serde_json::Value, stop: &dyn Fn() -> bool, reporting: Option<mrc_reporting::Context>) -> error::Result<serde_json::Value> {
    let request = protocol::interfaces::tool_files::Request::parse_invocation(value)
        .map_err(|_| error::Error::new(protocol::message::ErrorCode::InvalidRequest))?;
    let mut records = records::Records::new();
    records.reporting = reporting;
    records.trace_id = Some(request.trace_id);
    records.request_id = request.request_id;
    output::run(request.operation, request.config, stop, &records)
}
