//! Shared runtime-submission composer. No Gate or executable dependency in direct mode.
mod contract;
pub mod dependency;
pub mod response;
use response as output;
mod runtime;
mod process;
/// Synchronous Gate adapter entry shared by the tool and client executables.
pub use process::invoke as invoke_gate;
const CLIENT: bool = true;
pub use runtime::{invoke_async, invoke_queued, invoke_queued_owned};

/// Direct client entry for built-in callers. Gate bindings belong to the tool adapter.
pub async fn invoke_direct(
    request: protocol::interfaces::tool_runtime::Request,
    reporting: Option<mrc_reporting::Context>,
    cancelled: impl Fn() -> bool,
) -> serde_json::Value {
    use protocol::interfaces::tool_runtime::{Binding, Operation};
    if !matches!(
        &request.operation,
        Operation::Queue(_, Binding::Client(_))
            | Operation::Submit(_, Binding::Client(_))
            | Operation::SubmitGoal(_, Binding::Client(_))
            | Operation::ConsolidateGoal(_, Binding::Client(_))
            | Operation::Read(_, Binding::Client(_))
            | Operation::Release(_, Binding::Client(_))
    ) {
        return response::failure("rejected", "invalid_runtime_binding", false);
    }
    let mut call = match dependency::Call::prepare(
        request.trace_id,
        request.operation,
        request.request_id,
        &request.output_targets,
    ) {
        Ok(call) => call,
        Err(failure) => return failure,
    };
    call.reporting = reporting;
    invoke_async(call, cancelled).await
}

mod submission;
pub use submission::{compose_submission, compose_submission_as};
