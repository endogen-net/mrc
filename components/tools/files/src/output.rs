use protocol::interfaces::tool_files::*;
use serde_json::{Value, json};
pub fn discovery() -> Value {
    let contracts:Vec<_>=std::iter::once("describe_tools").chain(NAMES.iter().copied()).map(|name|json!({
        "id":format!("{COMPONENT}/{name}"),"version":1,"invocation":["invoke"],"transport":"json-lines",
        "max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,"request":request_schema(name),
        "response":response_schema(name),"configuration":request_schema(name)["properties"]["config"],
        "configuration_location":"config","execution":crate::records::metadata(),
    })).collect();
    json!({"discovery_version":2,"component":{"role":"tool","id":COMPONENT,"executable":COMPONENT,"version":env!("CARGO_PKG_VERSION"),
        "description":"Native text-file and bounded file-discovery tools for the execution host."},"contracts":contracts})
}
pub fn run(operation: Operation, config: Option<Config>, stop: &dyn Fn()->bool,records:&crate::records::Records) -> crate::error::Result<Value> {
    if matches!(operation,Operation::Describe) {return Ok(json!({"tools":descriptions()}));}
    if let Operation::InvalidArguments(error) = &operation {
        return Ok(serde_json::to_value(OperationErrorResult {
            is_error: true,
            error: protocol::tools::OperationError {
                code: protocol::message::ErrorCode::InvalidRequest,
                message: format!("Invalid tool arguments: {error}. Check the advertised parameter schema, including field types, bounds and SHA-256 format (64 lowercase hexadecimal characters). No changes were applied."),
            },
            effects: MutationResult::default(),
        }).expect("owned argument rejection serializes"));
    }
    let regex = if let Operation::Search(a) = &operation {
        if matches!(a.mode, SearchMode::Regex) {
            match regex::RegexBuilder::new(&a.query).case_insensitive(!a.case_sensitive)
                .size_limit(1024 * 1024).dfa_size_limit(1024 * 1024).build() {
                Ok(re) => Some(re),
                Err(error) => {
                    let mut failure=crate::error::Error::new(protocol::message::ErrorCode::InvalidRequest);
                    failure.facts=mrc_reporting::native_facts(&error);
                    records.operation_observation(&failure).map_err(|error|crate::error::Error::new(protocol::message::ErrorCode::OutputDeliveryFailed).native(error))?;
                    return Ok(serde_json::to_value(OperationErrorResult {
                    is_error: true,
                    error: protocol::tools::OperationError {
                        code: protocol::message::ErrorCode::InvalidRequest,
                        message: format!("Invalid or oversized Rust regex: {error}"),
                    },
                    effects: MutationResult::default(),
                }).expect("regex rejection serializes"));},
            }
        } else {None}
    } else {None};
    let fs=crate::filesystem::Filesystem::new(&config.expect("admitted operation configuration"),stop)?;
    fn value<T: serde::Serialize>(r: crate::error::Result<T>) -> crate::error::Result<Value> {
        r.map(|v|serde_json::to_value(v).expect("owned product serializes"))
    }
    let result = match operation {
        Operation::Read(a)=>value(fs.read(a)),
        Operation::Tail(a)=>value(fs.read_tail(a)),
        Operation::Write(a)=>value(fs.write(a)),
        Operation::Edit(a)=>value(fs.edit(a)),
        Operation::Patch(a)=>value(crate::patch::apply(&fs,a)),
        Operation::List(a)=>value(crate::discovery::list(&fs,a)),
        Operation::Find(a)=>value(crate::discovery::find(&fs,a)),
        Operation::Search(a)=>value(crate::discovery::search(&fs,a,regex)).and_then(|result| {
            if serde_json::to_vec(&result).expect("search result encoding").len() > MAX_RESPONSE - 1024 {
                Err(crate::error::Error::new(protocol::message::ErrorCode::OutputLimit))
            } else {Ok(result)}
        }),
        Operation::Info(a)=>value(crate::discovery::info(&fs,a)),
        Operation::Describe | Operation::InvalidArguments(_)=>unreachable!("handled before filesystem access"),
    };
    match result {
        Err(e) if e.operation_message().is_some() => {
            // The owner classified a handled rejection, not a hard runtime failure.
            records.operation_observation(&e).map_err(|native|crate::error::Error::new(protocol::message::ErrorCode::OutputDeliveryFailed).native(native))?;
            let message = e.operation_message().expect("classified operation rejection");
            Ok(serde_json::to_value(OperationErrorResult {
                is_error: true,
                error: protocol::tools::OperationError { code: e.code, message },
                effects: e.effects,
            }).expect("owned rejection serializes"))
        }
        other => other,
    }
}
