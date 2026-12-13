use mrc_discovery_protocol::{codec, validation::Validate};
use mrc_wire_provider::turn::{Call, Message, ResultData, ToolDefinition};
use serde_json::json;

#[test]
fn completed_result_round_trips_without_interpreting_provider_content() {
    let value = json!({"text":"", "calls":[{"id":"c", "name":"exec", "arguments":{"command":"true"}}],
        "continuation":{"provider":"opaque", "output":[{"encrypted":"preserved"}]}, "usage":{"input_tokens":5}});
    let result: ResultData = codec::decode(&serde_json::to_vec(&value).unwrap(), 4096).unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&codec::encode(&result, 4096).unwrap()).unwrap(), value);
}
#[test]
fn malformed_completed_results_are_rejected_by_the_common_contract() {
    let base = json!({"text":"ok", "calls":[], "continuation":{"opaque":true}});
    for patch in [json!({"usage":null}), json!({"continuation":null}), json!({"extra":true}),
        json!({"calls":[{"id":"","name":"exec","arguments":{} }]}),
        json!({"calls":[{"id":"c","name":"exec","arguments":{}},{"id":"c","name":"exec","arguments":{}}]})] {
        let mut invalid = base.clone();
        invalid.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        assert!(codec::decode::<ResultData>(&serde_json::to_vec(&invalid).unwrap(), 4096).is_err());
    }
    assert!(codec::decode::<ResultData>(br#"{"text":"ok","text":"other","calls":[],"continuation":{}}"#, 4096).is_err());
}
#[test]
fn tools_validate_shape_not_arguments_or_schema_content() {
    let definition: ToolDefinition = serde_json::from_value(json!({"name":"exec_1","description":"Run", "parameters":{"type":"object","properties":{"anything":{}}}})).unwrap();
    definition.validate().unwrap();
    let mut invalid = definition.clone(); invalid.name = "not-a-name".into();
    assert!(invalid.validate().is_err());
    invalid = definition; invalid.parameters["type"] = json!("array");
    assert!(invalid.validate().is_err());
    let call: Call = codec::decode(br#"{"id":"one","name":"exec","arguments":{"arbitrary":null}}"#, 4096).unwrap();
    call.validate().unwrap();
    // Dispatch rejection belongs to Execute, not common call decoding.
    assert!(codec::decode::<Call>(br#"{"id":"one","name":"exec","arguments":[]}"#, 4096).is_ok());
}
#[test]
fn prepared_messages_preserve_empty_content_and_reject_unknown_roles() {
    let message: Message = serde_json::from_value(json!({"role":"user","content":""})).unwrap();
    assert!(message.content.is_empty());
    assert!(serde_json::from_value::<Message>(json!({"role":"system","content":"x"})).is_err());
}

fn settings_value() -> serde_json::Value {
    json!({"model":"gpt-6.1-sol", "instructions":"", "reasoning_effort":"low",
        "reasoning_summary":"none", "reasoning_context":"current_turn"})
}
#[test]
fn settings_round_trip_all_optional_selections_without_provider_checks() {
    use mrc_wire_provider::turn::Settings;
    for choice in [json!("auto"), json!("none"), json!("required"),
        json!({"function":"exec"}), json!({"allowed":{"mode":"required","tools":["exec"]}})] {
        let mut value = settings_value();value["parallel_tool_calls"]=json!(true);
        value["reasoning_mode"] = json!("pro");
        value["text_verbosity"] = json!("high");
        value["max_output_tokens"] = json!(u64::MAX);
        value["tool_choice"] = choice;
        let settings: Settings = codec::decode(&serde_json::to_vec(&value).unwrap(), 4096).unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&codec::encode(&settings, 4096).unwrap()).unwrap(), value);
    }
}
#[test]
fn settings_reject_invalid_shapes_without_inventing_defaults() {
    use mrc_wire_provider::turn::Settings;
    for patch in [json!({"model":""}), json!({"reasoning_effort":"unknown"}),
        json!({"max_output_tokens":0}), json!({"max_output_tokens":-1}),
        json!({"tool_choice":{"function":"bad-name"}}),
        json!({"tool_choice":{"allowed":{"mode":"auto","tools":[]}}}),
        json!({"tool_choice":{"allowed":{"mode":"auto","tools":["exec","exec"]}}}),
        json!({"extra":true})] {
        let mut value = settings_value();
        value.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        assert!(codec::decode::<Settings>(&serde_json::to_vec(&value).unwrap(), 4096).is_err(), "{value}");
    }
    for field in ["model", "instructions", "reasoning_effort", "reasoning_summary", "reasoning_context"] {
        let mut value = settings_value(); value.as_object_mut().unwrap().remove(field);
        assert!(codec::decode::<Settings>(&serde_json::to_vec(&value).unwrap(), 4096).is_err());
    }
    for field in ["reasoning_mode", "text_verbosity", "tool_choice", "max_output_tokens"] {
        let mut value = settings_value(); value[field] = serde_json::Value::Null;
        assert!(codec::decode::<Settings>(&serde_json::to_vec(&value).unwrap(), 4096).is_err());
    }
}
#[test]
fn named_tool_selections_use_the_same_supplied_definition_check() {
    use mrc_wire_provider::turn::{Settings, validate_tool_selection};
    let tools = vec![ToolDefinition { name:"exec".into(), description:"Execute".into(), parameters:json!({"type":"object"}) }];
    for (choice, valid) in [(json!({"function":"exec"}), true),
        (json!({"function":"missing"}), false),
        (json!({"allowed":{"mode":"auto","tools":["exec"]}}), true)] {
        let mut value = settings_value(); value["tool_choice"] = choice;
        let settings: Settings = codec::decode(&serde_json::to_vec(&value).unwrap(), 4096).unwrap();
        assert_eq!(validate_tool_selection(settings.tool_choice.as_ref(), &tools).is_ok(), valid);
    }
}
#[test]
fn entry_shapes_preserve_opaque_continuation_and_null_tool_output() {
    use mrc_wire_provider::turn::Entry;
    for value in [json!({"type":"message","message":{"role":"developer","content":""}}),
        json!({"type":"continuation","continuation":{"opaque":[1,2,3]}}),
        json!({"type":"tool_result","id":"c","output":null})] {
        let entry: Entry = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(entry).unwrap(), value);
    }
    for value in [json!({"type":"unknown"}),
        json!({"type":"tool_result","id":"c"}),
        json!({"type":"continuation"}),
        json!({"type":"message","message":{"role":"user","content":"hi"},"extra":true})] {
        assert!(serde_json::from_value::<Entry>(value).is_err());
    }
}

#[test]
fn invocation_defaults_and_shape_are_shared_without_authenticating_credentials() {
    use mrc_wire_provider::turn::Request;
    let base = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"turn",
        "input":{"context":[{"type":"message","message":{"role":"user","content":""}}]},
        "config":{"credentials":{"access_token":"fixture","expires_at":0},
        "settings":{"model":"test","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"}}});
    let request: Request = codec::decode(&serde_json::to_vec(&base).unwrap(), 4096).unwrap();
    assert_eq!(request.0.config.request_timeout_seconds, 0);
    assert!(request.0.input.tools.is_empty());
    // Expiry is an operational decision owned by Turn, not a shape check.
    for patch in [json!({"operation":"other"}), json!({"version":2}), json!({"observation":null}),
        json!({"input":{"context":[]}})] {
        let mut invalid = base.clone();
        invalid.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        assert!(codec::decode::<Request>(&serde_json::to_vec(&invalid).unwrap(), 4096).is_err());
    }
    let mut invalid = base.clone(); invalid["config"]["request_timeout_seconds"] = json!(3601);
    assert!(codec::decode::<Request>(&serde_json::to_vec(&invalid).unwrap(), 4096).is_err());
    invalid = base; invalid["config"]["credentials"]["access_token"] = json!("bad\nvalue");
    assert!(codec::decode::<Request>(&serde_json::to_vec(&invalid).unwrap(), 4096).is_err());
}

#[test]
fn product_preserves_partial_evidence_and_rejects_false_completion() {
    use mrc_wire_provider::turn::Product;
    for result in [json!({"result_complete":false,"provider_error":{"opaque":"evidence"},"provider_events":[{"type":"unknown"}]}),
        json!({"result_complete":false,"turn":{"provider_completed":true}}),
        json!({"result_complete":true,"turn":{"text":"ok","calls":[],"continuation":{"opaque":true}}})] {
        let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"request_id":"t1","result":result});
        let decoded: Product = codec::decode(&serde_json::to_vec(&value).unwrap(), 4096).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), value);
    }
    for result in [json!({"result_complete":true}), json!({"result_complete":true,"turn":{"provider_completed":true}}),
        json!({"result_complete":false,"turn":{"provider_completed":false}}),
        json!({"result_complete":false,"provider_response":null}), json!({"result_complete":false,"provider_events":null}),
        json!({"result_complete":false,"extra":true})] {
        let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":result});
        assert!(codec::decode::<Product>(&serde_json::to_vec(&value).unwrap(), 4096).is_err());
    }
}

#[test]
fn output_schema_is_optional_and_opaque_to_protocol_validation() {
    use mrc_wire_provider::turn::Settings;
    let mut value = json!({"model":"fixture","instructions":"unchanged","reasoning_effort":"none",
        "reasoning_summary":"none","reasoning_context":"current_turn"});
    let settings: Settings = codec::decode(&serde_json::to_vec(&value).unwrap(), 4096).unwrap();
    assert!(serde_json::to_value(settings).unwrap().get("output_format").is_none());
    value["output_format"] = json!({"type":"json_schema","name":"answer","strict":true,
        "schema":{"type":"deliberately-unsupported","custom_keyword":true}});
    let settings: Settings = codec::decode(&serde_json::to_vec(&value).unwrap(), 4096).unwrap();
    assert_eq!(serde_json::to_value(settings).unwrap()["output_format"], value["output_format"]);
    let validator = jsonschema::validator_for(&schemars::schema_for!(Settings).to_value()).unwrap();
    assert!(validator.is_valid(&value));
}

#[test]
fn provider_catalogue_keeps_constraints_and_literal_json_intact() {
    use mrc_wire_provider::turn::provider_tools;
    let literal = json!({"title":"value","x-mrc-sensitive":true,"x-mrc-runtime-constraints":[]});
    let parameters = json!({
        "$schema":"https://json-schema.org/draft/2020-12/schema","title":"GeneratedInput",
        "type":"object","additionalProperties":false,"required":["title"],
        "properties":{
            "title":{"type":"string","maxLength":160,"description":"Note name","x-mrc-sensitive":false},
            "x-mrc-sensitive":{"const":literal},
            "data":{"type":"array","items":{"anyOf":[
                {"type":"integer","minimum":1,"x-mrc-runtime-constraints":[{"id":"local"}]},
                {"type":"string","x-max-utf8-bytes":128}
            ]}}
        }
    });
    let tools = [ToolDefinition {
        name: "fixture".into(), description: "Test".into(), parameters: parameters.clone(),
    }];
    let projected = provider_tools(&tools);
    let args = &projected[0]["tools"][0]["parameters"];
    assert_eq!(tools[0].parameters, parameters);
    let mut expected = parameters;
    let root = expected.as_object_mut().unwrap();
    root.remove("$schema");
    root.remove("title");
    expected["properties"]["title"].as_object_mut().unwrap().remove("x-mrc-sensitive");
    expected["properties"]["data"]["items"]["anyOf"][0]
        .as_object_mut().unwrap().remove("x-mrc-runtime-constraints");
    assert_eq!(args, &expected);
    assert_eq!(projected[0]["tools"][0]["strict"], false);
}
