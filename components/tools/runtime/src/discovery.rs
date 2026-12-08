//! Public discovery and model-facing descriptions. Execution context is bound
//! declaratively by Execute, independently of operation names or Goal settings.
use serde_json::{Value, json};

pub fn tools() -> Value {
    crate::output::completed(
        json!({"tools":crate::contract::Operation::schema_definitions(false).into_iter()
        .filter(|(name, _, _, _)| name.starts_with("runtime_"))
        .map(|(name, parameters, _, description)| protocol::tools::Description {
            version:1, name:name.into(), description:description.into(), parameters,
            capture_directory:false, working_directory_config:None,
            host_session_config:Some("runtime.current_session_id".into()),
            runtime_target:Some("runtime".into()),
        }).collect::<Vec<_>>()}),
    )
}

pub fn discovery() -> Value {
    use crate::contract::*;
    let definitions = Operation::schema_definitions(crate::CLIENT);
    let configs: Vec<_> = definitions
        .into_iter()
        .map(|(_, _, config, _)| config)
        .collect();
    let mut request = request_schema(crate::CLIENT);
    request["x-mrc-framing"] =
        json!("one bounded UTF-8 JSON object per LF; duplicate keys rejected; no stream");
    json!({"discovery_version":2,"component":{"role":if crate::CLIENT {"adapter"} else {"tool"},"id":COMPONENT,
        "executable":COMPONENT,"version":env!("CARGO_PKG_VERSION"),"description":"Host-backed model runtime submission and collected Output reads."},
        "contracts":[{"id":COMPONENT,"version":1,"invocation":["invoke"],"transport":"json-lines",
        "max_input_bytes":MAX_REQUEST,"max_output_bytes":MAX_RESPONSE,"request":request,
        "configuration":{"anyOf":configs},"configuration_location":"config","response":response_schema(),"execution":crate::records::metadata()}]})
}

#[cfg(test)]
mod tests {
    #[test]
    fn runtime_tools_declare_nested_session_binding() {
        use protocol::validation::Validate;
        let value=super::tools();
        let tools=value["result"]["tools"].as_array().expect("completed tool catalog");
        assert!(!tools.is_empty());
        for tool in tools {
            let description:protocol::tools::Description=serde_json::from_value(tool.clone()).unwrap();
            description.validate().unwrap();
            assert_eq!(description.host_session_config.as_deref(),Some("runtime.current_session_id"));
        }
    }
}
