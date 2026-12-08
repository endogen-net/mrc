//! In-process source tools. The standalone entry uses the same operation implementation.
mod error;
mod observation;
mod output;
mod publication;
mod records;
mod session;
mod source;
mod syntax;
pub use error::Error;

pub fn invoke(value: serde_json::Value, stop: &dyn Fn() -> bool, context: &mrc_reporting::Context) -> Result<serde_json::Value, Error> {
    let request = protocol::interfaces::tool_code::Request::parse_invocation(value)
        .map_err(|_| Error::new(protocol::message::ErrorCode::InvalidRequest))?;
    output::run(request.operation, request.config, stop, context)
}

/// Standalone protocol entry; embedded callers use `invoke` instead.
pub use session::serve;
