use protocol::interfaces::tool_code::*;
use serde_json::{Value, json};
pub fn discovery() -> Value {
    let contracts: Vec<_> = std::iter::once("describe_tools").chain(NAMES).map(|name| json!({
        "id":format!("{COMPONENT}/{name}"),"version":1,"invocation":["invoke"],"transport":"json-lines",
        "max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,"request":request_schema(name),
        "response":response_schema(name),"configuration":if name=="describe_tools" {protocol::schemas::generated::<Empty>()} else {protocol::schemas::generated::<Config>()},
        "configuration_location":"config","execution":crate::records::metadata()
    })).collect();
    json!({"discovery_version":2,"component":{"role":"tool","id":COMPONENT,"executable":COMPONENT,
        "version":env!("CARGO_PKG_VERSION"),"description":"On-demand Rust source navigation; no cache, index service or source mutation."},"contracts":contracts})
}
pub fn run(
    operation: Operation,
    config: Option<Config>,
    stop: &dyn Fn() -> bool,
    context: &mrc_reporting::Context,
) -> crate::error::Result<Value> {
    match operation {
        Operation::Describe => Ok(json!({"tools":descriptions()})),
        Operation::InvalidArguments(error) => Ok(serde_json::to_value(OperationErrorResult {
            is_error: true,
            error: protocol::tools::OperationError {
                code: protocol::message::ErrorCode::InvalidRequest,
                message: format!("Invalid code tool arguments: {error}"),
            },
        })
        .expect("rejection")),
        operation => crate::source::run(operation, &config.expect("admitted configuration"), stop, context)
            .map(|v| serde_json::to_value(v).expect("source result")),
    }
}
