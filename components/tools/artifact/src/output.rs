use serde_json::{Value, json};
pub fn completed(result: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"status":"completed","result":result})
}
pub fn failure(status: &str, code: &str, uncertain: bool) -> Value {
    let mut v = json!({"protocol":"mrc-component","version":1,"status":if uncertain { "failed" } else { status },
        "error":{"code":code,"message":"Artifact tool operation did not complete; inspect the code and settlement."}});
    if uncertain {
        v["settlement"] = json!("uncertain");
    }
    v
}
pub fn tools() -> Value {
    completed(
        json!({"tools":crate::contract::Operation::schema_definitions().into_iter()
        .filter(|(name, _, _, _)| *name != "describe_tools")
        .map(|(name, parameters, _, description)| protocol::tools::Description {
            version: 1, name: name.into(), description: description.into(), parameters, capture_directory: false, working_directory_config: None, host_session_config: None, runtime_target: Some("artifact".into()),
        })
        .collect::<Vec<_>>()}),
    )
}
pub fn discovery() -> Value {
    use crate::contract::*;
    let configs: Vec<_> = Operation::schema_definitions()
        .into_iter()
        .map(|(_, _, config, _)| config)
        .collect();
    let mut request = protocol::interfaces::tool_artifact::request_schema();
    request["x-mrc-framing"] =
        json!("one bounded UTF-8 JSON object per LF; duplicate keys rejected; no stream");
    request["x-mrc-lifecycle"] = json!({"default_timeout_seconds":10,"cleanup_seconds":CLEANUP_SECONDS,"delivery_seconds":DELIVERY_SECONDS,
        "cleanup":"Own the adapter helper; Gate owns the target process; lost connection never confirms remote cancellation",
        "paths":"Store paths belong to the Artifact target host, never the tool host"});
    json!({"discovery_version":2,"component":{"role":"tool","id":COMPONENT,"executable":COMPONENT,"version":env!("CARGO_PKG_VERSION"),"description":"Retrieve retained artifact bytes through Runtime Gate; no local store access."},"contracts":[{
        "id":COMPONENT,"version":1,"invocation":["invoke"],"transport":"json-lines","max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,
        "request":request,
        "configuration":{"anyOf":configs},"configuration_location":"config","response":response_schema(),"execution":crate::records::metadata()
    }]})
}
