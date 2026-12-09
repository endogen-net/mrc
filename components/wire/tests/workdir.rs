use mrc_wire_execute::execute;
use mrc_wire_session::{goal, run};
use mrc_discovery_protocol::{tools::Description, validation::Validate};
use serde_json::{Value, json};

#[test]
fn working_directory_is_optional_and_validated_without_filesystem_access() {
    let mut value: Value =
        serde_json::from_str(include_str!("../../setup/examples/runtime.json")).unwrap();
    value["execution"]["tool_binaries"]=json!([]);
    value["execution"]["tool_config"]=json!({});
    let mut config: run::ExecutionConfig =
        serde_json::from_value(value["execution"].take()).unwrap();
    assert!(config.workdir.is_none());
    config.workdir = Some("/remote-only/project".into());
    run::validate_execution(&config).unwrap();
    for path in ["", "relative", "/invalid\0path"] {
        config.workdir = Some(path.into());
        assert!(run::validate_execution(&config).is_err());
    }
    let definition:goal::PathDefinition=serde_json::from_value(json!({"path":"/remote-only/project","working_directory":true})).unwrap();
    definition.validate().unwrap();
}

#[test]
fn execute_round_trips_directory_and_rejects_invalid_values() {
    let mut value = json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"describe","input":{},"config":{"paths":[],"workdir":"/remote-only/project"}});
    let request = execute::Request::from_value(value.clone()).unwrap();
    assert_eq!(request.workdir.as_deref(), Some("/remote-only/project"));
    let encoded = serde_json::to_value(request).unwrap();
    assert_eq!(encoded["config"]["workdir"], "/remote-only/project");
    for path in [json!("relative"), json!(""), json!("/bad\0path"), json!(42)] {
        value["config"]["workdir"] = path;
        assert!(execute::Request::from_value(value.clone()).is_err());
    }
    value["config"].as_object_mut().unwrap().remove("workdir");
    let encoded = serde_json::to_value(execute::Request::from_value(value).unwrap()).unwrap();
    assert!(encoded["config"].get("workdir").is_none());
}

#[test]
fn tool_declares_directory_config_without_overriding_protected_transport_fields() {
    let mut description = Description {
        version: 1,
        name: "custom".into(),
        description: "custom".into(),
        parameters: json!({"type":"object"}),
        capture_directory: false,
        runtime_target: None,
        working_directory_config: Some("project_root".into()),
        host_session_config: None,
    };
    description.validate().unwrap();
    for key in ["", "bad.key/path", "runtime_gate", "capture_directory"] {
        description.working_directory_config = Some(key.into());
        assert!(description.validate().is_err());
    }
}
