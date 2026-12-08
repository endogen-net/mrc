//! Auth input normalization. Wire owns the exchanged contract; Auth owns
//! storage precedence, host constraints and safe credential delivery policy.
use crate::{AuthError, Result, definitions};
use mrc_discovery_protocol::{interfaces::auth as wire};
use serde_json::Value;
use std::path::PathBuf;

pub use wire::{MAX_REQUEST_BYTES, Operation, valid_account_id};
pub struct Directory(PathBuf);
impl Directory {
    pub fn as_path(&self) -> &std::path::Path { &self.0 }
    pub(crate) fn into_path(self) -> PathBuf { self.0 }
}
/// Normalized component-owned input, not a second public protocol definition.
pub struct Request {
    pub trace_id: mrc_discovery_protocol::correlation::TraceId,
    pub operation: Operation,
    pub directory: Directory,
    pub output_targets:Vec<mrc_discovery_protocol::output::Target>,
    pub result_delivery:mrc_discovery_protocol::output::ResultDelivery,
    pub request_id: Option<String>,
}
pub fn schema(operation: &str) -> Option<Value> {
    let mut schema = wire::request_schema(operation)?;
    schema["properties"]["config"]["properties"]["directory"] = definitions::directory_schema();

    if operation!="credentials" {
        schema["properties"]["input"]["description"]=serde_json::json!(definitions::command_description(operation).expect("Auth operation description"));
    }
    Some(schema)
}
pub fn directory(explicit: Option<PathBuf>) -> Result<Directory> {
    let directory = match explicit { Some(path) => path, None => definitions::default_directory()?, };
    if !definitions::valid_directory(&directory) { return Err(AuthError::Storage); }
    Ok(Directory(directory))
}
pub fn normalize(value: Value, terminal_stdout: bool) -> Result<Request> {
    let request: wire::Request = serde_json::from_value(value).map_err(|error| AuthError::InvalidRequest.json_error(&error,"decode_input"))?;
    let operation = request.operation().map_err(|error| AuthError::InvalidRequest.safe_native(&error,"validate_input"))?;
    if matches!(operation, Operation::Credentials { .. }) && terminal_stdout { return Err(AuthError::UnsafeOutput); }
    let wire = request.0;
    if matches!(operation,Operation::Credentials{..}) && wire.result_delivery==mrc_discovery_protocol::output::ResultDelivery::Targets {return Err(AuthError::UnsafeOutput);}
    Ok(Request {
        trace_id: wire.trace_id, operation, directory: directory(Some(PathBuf::from(wire.config.directory)))?,
        output_targets:wire.output_targets,result_delivery:wire.result_delivery,
        request_id: wire.request_id,
    })
}
pub(crate) fn account_schema() -> Value { wire::account_schema() }
pub fn rejected_request_id(value: &Value) -> Option<String> {
    value.as_str().filter(|id| !id.is_empty() && id.len() <= mrc_discovery_protocol::message::MAX_REQUEST_ID_BYTES).map(str::to_owned)
}
pub fn decode(bytes: &[u8]) -> std::result::Result<Value, mrc_discovery_protocol::validation::Invalid> {
    mrc_discovery_protocol::codec::decode_value(bytes, MAX_REQUEST_BYTES)
}
