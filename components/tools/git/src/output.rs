use mrc_wire_files::tool_git::*;
use serde_json::{Value, json};
pub fn discovery(writer:bool) -> Value {
    let (component,names,description) = if writer {
        (WRITER,&["git_apply"][..],"Check or apply a supplied Git patch at a worktree root.")
    } else {
        (COMPONENT,&NAMES[..],"Bounded read-only Git status, diff and history on the execution host.")
    };
    let contracts: Vec<_> = std::iter::once("describe_tools").chain(names.iter().copied()).map(|name| json!({
        "id":format!("{component}/{name}"),"version":1,"invocation":["invoke"],"transport":"json-lines",
        "max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,"request":request_schema(name),
        "response":response_schema_for(name,writer),"configuration":configuration_schema(name),
        "configuration_location":"config","execution":crate::records::metadata()
    })).collect();
    json!({"discovery_version":2,"component":{"role":"tool","id":component,"executable":component,
        "version":env!("CARGO_PKG_VERSION"),"description":description},"contracts":contracts})
}
pub fn run(operation: Operation, config: Option<Config>, stop: &dyn Fn() -> bool, context:&mrc_reporting::Context) -> crate::process::Result<Value> {
    match operation {
        Operation::WriterDescribe => Ok(json!({"tools":writer_descriptions()})),
        Operation::Apply(input,capture) => crate::apply::run(input,config.expect("writer config"),capture,stop),
        Operation::Describe => Ok(json!({"tools":descriptions()})),
        Operation::InvalidArguments(_, error) => Ok(serde_json::to_value(OperationErrorResult {is_error:true,
            error:protocol::tools::OperationError {code:protocol::message::ErrorCode::InvalidRequest,
                message:format!("Invalid Git tool arguments: {error}")}, stderr:None}).expect("rejection")),
        operation => {
            let mut config = config.expect("admitted Git configuration");
            let cwd = match &operation {
                Operation::Status(a) => &a.cwd, Operation::Diff(a) => &a.cwd,
                Operation::Log(a) => &a.cwd, _ => unreachable!(),
            };
            if let Some(cwd) = cwd {config.cwd = cwd.clone();}
            let result = crate::repository::run(operation, &config, stop, context)?;
            if serde_json::to_vec(&result).expect("Git result encoding").len() > MAX_RESPONSE - 1024 {
                return Err(crate::process::Error::new(protocol::message::ErrorCode::OutputLimit));
            } Ok(result)
        },
    }
}
