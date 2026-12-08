use mrc_discovery_protocol::interfaces::{run, submit};
use serde_json::{Value, json};

fn runtime() -> Value {
    serde_json::from_str(include_str!("../../setup/examples/runtime.json")).unwrap()
}

#[test]
fn provider_address_is_optional_and_survives_runtime_to_run_conversion() {
    for url in [None, Some("http://127.0.0.1:8089/v1/responses"), Some("https://provider.example/custom/responses?deployment=test")] {
        let mut value = runtime();
        if let Some(url) = url { value["execution"]["response_url"] = json!(url); }
        let runtime: submit::RuntimeDefinition = serde_json::from_value(value).unwrap();
        runtime.validate().unwrap();
        assert_eq!(runtime.execution.response_url.as_deref(), url);
        let execution = runtime.execution.with_tools(submit::ToolDefinition{history_reader:None,tool_binaries: vec![], tool_config: Default::default() });
        run::validate_execution(&execution).unwrap();
        assert_eq!(execution.response_url.as_deref(), url);
        let encoded = serde_json::to_value(execution).unwrap();
        assert_eq!(encoded.get("response_url"), url.map(|url| json!(url)).as_ref());
    }
}

#[test]
fn runtime_rejects_wrong_endpoint_shape_but_leaves_url_semantics_to_turn() {
    for invalid in [json!(42), json!({"url":"http://example.test"}), json!([]), json!("")] {
        let mut value = runtime();
        value["execution"]["response_url"] = invalid;
        let admitted = serde_json::from_value::<submit::RuntimeDefinition>(value);
        assert!(admitted.is_err() || admitted.unwrap().validate().is_err());
    }
    let mut value = runtime();
    value["execution"]["response_url"] = json!("not-a-url");
    // Wire owns shape, not provider URL semantics or network reachability.
    serde_json::from_value::<submit::RuntimeDefinition>(value).unwrap().validate().unwrap();
}
