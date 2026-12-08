use serde_json::{Value, json};
pub fn completed(result: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"status":"completed","result":result})
}
pub fn failure(status: &str, code: &str, uncertain: bool) -> Value {
    let mut v = json!({"protocol":"mrc-component","version":1,"status":if uncertain { "failed" } else { status },
        "error":{"code":code,"message":"Queue tool operation did not complete; inspect the code and settlement."}});
    if uncertain { v["settlement"] = json!("uncertain"); }
    v
}
pub fn tools() -> Value {
    completed(json!({"tools":protocol::interfaces::tool_queue::schema_definitions(false).into_iter()
        .filter(|(name, _, _, _)| *name != "describe_tools")
        .map(|(name, parameters, _, description)| protocol::tools::Description {
            version: 1, name: name.into(), description: description.into(), parameters, capture_directory: false, working_directory_config: None, host_session_config: None, runtime_target: Some("runtime".into()),
        })
        .collect::<Vec<_>>()}))
}
pub fn discovery() -> Value {
    use crate::contract::*;
    let configs: Vec<_> = protocol::interfaces::tool_queue::schema_definitions(false).into_iter().map(|(_,_,config,_)| config).collect();
    let mut request = protocol::interfaces::tool_queue::request_schema();
    request["x-mrc-framing"] = json!("one bounded UTF-8 JSON object per LF; duplicate keys rejected; no stream");
    request["x-mrc-lifecycle"] = json!({"default_timeout_seconds":120,"cleanup_seconds":CLEANUP_SECONDS,"delivery_seconds":DELIVERY_SECONDS,
        "cleanup":"Own the adapter helper; Gate owns the target process; lost connection never confirms remote cancellation",
        "queue":"Host-owned submission Queue; stable numbers, soft delete/restore, start, autostart and graceful steering stop; no retries or replay"});
    json!({"discovery_version":2,"component":{"role":"tool","id":COMPONENT,"executable":COMPONENT,"version":env!("CARGO_PKG_VERSION"),"description":"Manage Host submission Queues through Runtime Gate and the shared runtime client."},"contracts":[{
        "id":COMPONENT,"version":1,"invocation":["invoke"],"transport":"json-lines","max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,
        "request":request,
        "configuration":{"anyOf":configs},"configuration_location":"config","response":response_schema(),"execution":crate::records::metadata()
    }]})
}
