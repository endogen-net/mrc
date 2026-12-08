mod broker;
mod contract;
mod dependency;
mod observation;
mod output;
mod process;
mod publication;
mod records;
mod session;
const CLIENT: bool = false;
/// Executable transport boundary; embedded callers use `invoke` instead.
pub fn serve() -> i32 { session::serve() }

/// Authoritative model-tool definitions, without spawning an executable.
pub fn descriptions() -> Vec<protocol::tools::Description> {
    serde_json::from_value(output::tools()["result"]["tools"].clone()).expect("owned tool descriptions")
}
/// Embedded invocation. No signal handlers, stdin/stdout changes, or process exit.
/// The configured Gate helper remains the existing transport boundary.
pub fn invoke(value: serde_json::Value, cancelled: &dyn Fn() -> bool,
              reporting: &mrc_reporting::Context) -> serde_json::Value {
    let request = match contract::Request::parse(value, false) {
        Ok(request) => request,
        Err(error) => {
            let mut reply = output::failure("rejected", "invalid_request", false);
            if let Ok(record) = reporting.error("invalid_request", "Tool request rejected",
                serde_json::json!({"validation":error.to_string()}).as_object().unwrap().clone(),
                Some(protocol::message::ErrorOutcome::Rejected), false) {
                reply["causes"] = serde_json::json!([record.id()]);
            }
            return reply;
        }
    };
    match request.operation {
        contract::Operation::Describe => output::tools(),
        operation => match dependency::Call::prepare(request.trace_id, operation, request.request_id, &request.output_targets) {
            Ok(call) => process::invoke_with_cancel(call, cancelled),
            Err(failure) => failure,
        }
    }
}
