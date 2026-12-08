//! In-process read-only Git tools; process execution stays with this owner.
mod session;
mod records;
mod publication;
mod observation;
mod output;
mod process;
mod repository;
pub use process::Error;

pub fn invoke(value: serde_json::Value, stop: &dyn Fn() -> bool, context: &mrc_reporting::Context) -> Result<serde_json::Value, Error> {
    let request = protocol::interfaces::tool_git::Request::parse_invocation(value)
        .map_err(|_| Error::new(protocol::message::ErrorCode::InvalidRequest))?;
    output::run(request.operation, request.config, stop, context)
}

/// Standalone protocol entry; embedded callers use `invoke` instead.
pub use session::serve;
