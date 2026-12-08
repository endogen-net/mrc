use mrc_discovery_protocol::{commands,interfaces::{cli,run},validation::Validate};
use serde_json::json;
fn fixture()->serde_json::Value{json!({"type":"object","x-mrc-outcome":"receipt_only",
    "x-mrc-text":{"positionals":["text"],"options":{"--count":"count","--enabled":"enabled"}},
    "properties":{"type":{"const":"apply"},"text":{"type":"string"},"count":{"type":"integer"},"enabled":{"type":"boolean"}},
    "required":["type","text"],"additionalProperties":false})}
#[test]fn exact_scalar_projection_and_json_baseline(){
    let schema=fixture();let commands=commands::declared(&schema,"type",false).unwrap();let c=&commands[0];
    assert_eq!(c.text_input("\" a  b\\n雪 \" --count 7 --enabled false").unwrap(),json!({"text":" a  b\n雪 ","count":7,"enabled":false}));
    assert_eq!(c.text_input("\"--literal\"").unwrap(),json!({"text":"--literal"}));
    assert_eq!(c.text_input(r#"{"text":"literal","count":7,"enabled":false}"#).unwrap(),json!({"text":"literal","count":7,"enabled":false}));
    for bad in ["x --count 1 --count 2","x --enabled yes","x --count 1.5","x --count \"7\"","x --unknown a","x more","\"unterminated","\"x\"tail",r#"{"text":"a","text":"b"}"#,"{} {}"]{assert!(c.text_input(bad).is_err(),"{bad}");}
}
#[test]fn malformed_mapping_fails_discovery_not_invocation(){
    for mapping in [json!({"positionals":["missing"]}),json!({"positionals":["type"]}),json!({"positionals":["text","text"]}),json!({"positionals":["text"],"options":{"--text":"text"}}),json!({"options":{"--help":"text"}}),json!({"invented":true})]{
        let mut schema=fixture();schema["x-mrc-text"]=mapping;assert!(commands::declared(&schema,"type",false).is_err());
    }
    let mut schema=fixture();schema["properties"]["text"]=json!({"type":"object"});assert!(commands::declared(&schema,"type",false).is_err());
}
#[test]fn owner_text_and_structured_requests_are_identical(){
    let description=run::live_description();description.validate().unwrap();
    let commands=description.commands().unwrap();let command=commands.iter().find(|c|c.operation=="steering").unwrap();
    let mut text=command.text_input("\"keep  spacing\"").unwrap();text["type"]=json!("steering");
    assert_eq!(text,serde_json::to_value(run::RuntimeControl::Steering{text:"keep  spacing".into()}).unwrap());
    let description=cli::live_description();description.validate().unwrap();
    let commands=description.commands().unwrap();let command=commands.iter().find(|c|c.operation=="future_reasoning_set").unwrap();
    let mut text=command.text_input("high").unwrap();text["type"]=json!("future_reasoning_set");
    let parsed:cli::LiveCommand=serde_json::from_value(text.clone()).unwrap();parsed.validate().unwrap();
    jsonschema::validator_for(&command.request_schema()).unwrap().validate(&text).unwrap();
    text["effort"]=json!("HIGH");assert!(jsonschema::validator_for(&command.request_schema()).unwrap().validate(&text).is_err());
}

#[test]fn tool_descriptions_project_run_owner_without_changing_structured_inputs(){
    use mrc_discovery_protocol::interfaces::tool_host;
    let definitions=tool_host::Operation::schema_definitions(false);
    for operation in ["activity_steer","set_reasoning_effort"] {
        let (_,input,_,description)=definitions.iter().find(|(name,_,_,_)|*name==operation).unwrap();
        assert!(description.contains("Owner: run; access: live; target: exact live instance"));
        assert!(description.contains("delivery receipt"));assert!(!input["properties"].as_object().unwrap().contains_key("command_text"));
    }
    let (_,_,_,host)=definitions.iter().find(|(name,_,_,_)|*name=="activity_cancel").unwrap();
    assert!(host.contains("Owner: host; access: bin"));
}
