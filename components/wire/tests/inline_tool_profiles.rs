use mrc_discovery_protocol::{codec, validation::Validate};
use mrc_wire_session::{goal, submit};
use serde_json::{json, Value};

fn profile() -> Value {
    json!({"name":"project-tools","definition":{
        "tool_binaries":["/project/tool"],
        "tool_config":{"/project/tool":{"mode":"check"}}
    }})
}

#[test]
fn inline_definitions_use_the_ordinary_profile_validator() {
    let valid: submit::InlineToolProfile = serde_json::from_value(profile()).unwrap();
    valid.validate().unwrap();
    let mut invalid = profile();
    invalid["definition"]["tool_config"]["/unselected/tool"] = json!({});
    let invalid: submit::InlineToolProfile = serde_json::from_value(invalid).unwrap();
    assert!(invalid.definition.validate().is_err());
    assert!(invalid.validate().is_err());
    assert!(submit::validate_inline_tool_profiles(&vec![valid; 33]).is_err());
}

#[test]
fn submission_schema_and_decoder_expose_optional_inline_profiles() {
    let mut request: Value = serde_json::from_str(include_str!("../../submit/examples/standalone.json")).unwrap();
    let validator = jsonschema::validator_for(&submit::request_schema()).unwrap();
    assert!(validator.is_valid(&request));
    assert!(codec::decode::<submit::Request>(&serde_json::to_vec(&request).unwrap(), submit::MAX_REQUEST).is_ok());
    request["input"]["inline_tool_profiles"] = json!([profile()]);
    assert!(validator.is_valid(&request));
    let decoded = codec::decode::<submit::Request>(&serde_json::to_vec(&request).unwrap(), submit::MAX_REQUEST).unwrap();
    assert_eq!(decoded.0.input.inline_tool_profiles[0].name, "project-tools");
    for invalid in [Value::Null, json!({}), json!([{"name":"bad","definition":{"tool_binaries":[],"tool_config":{},"unknown":true}}]), json!([{"name":"../bad","definition":{"tool_binaries":[],"tool_config":{}}}]), json!(vec![profile(); 33])] {
        request["input"]["inline_tool_profiles"] = invalid;
        assert!(!validator.is_valid(&request));
        assert!(codec::decode::<submit::Request>(&serde_json::to_vec(&request).unwrap(), submit::MAX_REQUEST).is_err());
    }
}

#[test]
fn goal_inline_profiles_share_schema_validation_and_empty_default() {
    let mut definition = json!({"name":"/project","instructions":"","locations":[],"scope_id":"scope","runtime_ref":"default"});
    let validator = jsonschema::validator_for(&serde_json::to_value(schemars::schema_for!(goal::GoalDefinition)).unwrap()).unwrap();
    let empty: goal::GoalDefinition = serde_json::from_value(definition.clone()).unwrap();
    assert!(empty.inline_tool_profiles.is_empty());
    assert!(serde_json::to_value(empty).unwrap().get("inline_tool_profiles").is_none());
    definition["inline_tool_profiles"] = json!([profile()]);
    assert!(validator.is_valid(&definition));
    let decoded: goal::GoalDefinition = serde_json::from_value(definition.clone()).unwrap();
    decoded.validate().unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), definition);
    definition["inline_tool_profiles"] = Value::Null;
    assert!(!validator.is_valid(&definition));
    assert!(serde_json::from_value::<goal::GoalDefinition>(definition).is_err());
}
