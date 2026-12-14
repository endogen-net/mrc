use serde_json::{json, Value};
#[cfg(test)]
pub const CODES: &[&str] = &[
    "invalid_cli", "input_framing_failed", "input_read_failed", "signal_setup_failed", "output_delivery_failed",
    "invalid_request", "request_limit", "dependency_spawn_failed", "dependency_io_failed",
    "dependency_diagnostics_invalid", "dependency_response_invalid", "dependency_session_failed", "dependency_response_limit",
    "dependency_timeout", "dependency_cleanup_uncertain", "cancelled", "response_limit", "runtime_gate_failed",
    "not_found", "conflict", "input_invalid", "session_failed",
];
pub fn completed(result: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"status":"completed","result":result})
}
pub fn failure(status: &str, code: &str, uncertain: bool) -> Value {
    let mut value = json!({"protocol":"mrc-component","version":1,"status":if uncertain {"failed"} else {status},
        "error":{"code":code,"message":"Activity operation did not complete; inspect the code and settlement."}});
    if uncertain { value["settlement"] = json!("uncertain"); }
    value
}
pub fn tools() -> Value {
    completed(json!({"tools":crate::contract::Operation::schema_definitions(false).into_iter()
        // Keep the explicit component operation for native callers. Run
        // supplies its own model tool without a Host route or mailbox.
        .filter(|(name, _, _, _)| *name != "describe_tools" && *name != mrc_wire_session::run::REASONING_TOOL)
        .map(|(name, parameters, _, description)| protocol::tools::Description {
            version:1, name:name.into(), description:description.into(), parameters,
            capture_directory:false, working_directory_config:None, host_session_config:None, runtime_target:Some("host".into()),
        }).collect::<Vec<_>>()}))
}
pub fn discovery() -> Value {
    use crate::contract::*;
    let definitions = Operation::schema_definitions(crate::CLIENT);
    let configs: Vec<_> = definitions.into_iter().map(|(_, _, config, _)| config).collect();
    let mut request = request_schema(crate::CLIENT);
    request["x-mrc-framing"] = json!("one bounded UTF-8 JSON object per LF; duplicate keys rejected; no stream");
    let mut discovery = json!({"discovery_version":2,"component":{"role":if crate::CLIENT {"adapter"} else {"tool"},"id":COMPONENT,
        "executable":COMPONENT,"version":env!("CARGO_PKG_VERSION"),"description":"Activity inspection, cancellation, steering and run reasoning control through the Host public interface."},
        "contracts":[{"owner":"host","id":COMPONENT,"version":1,"invocation":["invoke"],"transport":"json-lines",
        "max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,"request":request,
        "configuration":{"anyOf":configs},"configuration_location":"config","response":response_schema(),"execution":crate::records::metadata()}]});
    if crate::CLIENT {
        use mrc_wire_host::queue;
        discovery["contracts"].as_array_mut().expect("contracts").push(json!({
            "owner":"queue","id":queue::SUBMISSION_INTERFACE,"version":1,"invocation":["invoke"],"transport":"json-lines",
            "max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,
            "request":queue::submission_requests::<ClientConfig>(),"response":queue::submission_response_schema(),
            "configuration":protocol::schemas::generated::<ClientConfig>(),"configuration_location":"config","execution":crate::records::metadata()
        }));
    }
    discovery
}
