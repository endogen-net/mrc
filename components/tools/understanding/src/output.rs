use serde_json::{Value, json};
pub fn completed(result: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"status":"completed","result":result})
}
pub fn failure(status: &str, code: &str, uncertain: bool) -> Value {
    let mut v = json!({"protocol":"mrc-component","version":1,"status":if uncertain { "failed" } else { status },
        "error":{"code":code,"message":"Understanding tool operation did not complete; inspect the code and settlement."}});
    if uncertain { v["settlement"] = json!("uncertain"); }
    v
}
pub fn tools() -> Value {
    completed(json!({"tools":crate::contract::Operation::schema_definitions().into_iter()
        .filter(|(name, _, _, _)| *name == "understanding_publish")
        .map(|(name, parameters, _, description)| protocol::tools::Description {
            version: 1, name: name.into(), description: description.into(), parameters, capture_directory: false, working_directory_config: None, host_session_config: None, runtime_target: Some("understanding".into()),
        })
        .collect::<Vec<_>>()}))
}
pub fn discovery() -> Value {
    use crate::contract::*;
    let configs: Vec<_> = Operation::schema_definitions().into_iter().map(|(_,_,config,_)| config).collect();
    let mut request = protocol::interfaces::tool_understanding::request_schema();
    request["x-mrc-framing"] = json!("one bounded UTF-8 JSON object per LF; duplicate keys rejected; no stream");
    request["x-mrc-lifecycle"] = json!({"default_timeout_seconds":null,"cleanup_seconds":CLEANUP_SECONDS,"delivery_seconds":DELIVERY_SECONDS,
        "cleanup":"Signal the owned process group before reaping; direct child reaping bounded; failed cleanup is uncertain",
        "publication":"Caller-pinned history boundary and guard; no retry or refresh; lost publication reply is uncertain"});
    json!({"discovery_version":2,"component":{"role":"tool","id":COMPONENT,"executable":COMPONENT,"version":env!("CARGO_PKG_VERSION"),"description":"Caller-bound consolidation tools through the configured Runtime Gate."},"contracts":[{
        "id":COMPONENT,"version":1,"invocation":["invoke"],"transport":"json-lines","max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,
        "request":request,
        "configuration":{"anyOf":configs},"configuration_location":"config","response":response_schema(),"execution":crate::records::metadata()
    }]})
}
