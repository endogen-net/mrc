use mrc_discovery_protocol::{Contract, interfaces::{invocation::{Endpoint, Address}, state}, schemas, validation::Validate};
use serde_json::{Value, json};

fn contract(mut request: Value) -> Contract {
    let envelope=json!({"const":"mrc-component"});
    if let Some(variants)=request.get_mut("oneOf").and_then(Value::as_array_mut){for variant in variants{variant["properties"]["protocol"]=envelope.clone();}}
    else{request["properties"]["protocol"]=envelope;}
    Contract {
        owner: Some("fixture".into()),
        id: "mrc-component".into(), version: 1, transport: "stdio".into(),
        invocation: vec!["invoke".into()], configuration_location: "request.config".into(),
        request, configuration: json!({"type":"object"}), response: None,
        max_input_bytes: state::MAX_REQUEST as u64, max_output_bytes: None, execution: None,
    }
}
fn base_endpoint() -> Value { json!({"command":"/remote-local/mrc-state","args":["invoke"]}) }

#[test]
fn goal_commands_and_help_are_projected_from_the_owner_enum() {
    use mrc_discovery_protocol::interfaces::goal;
    let contract=contract(goal::request_schema());
    let commands=contract.commands().unwrap();
    assert_eq!(commands.len(),21);
    let response=goal::response_schema();
    for command in commands {
        assert!(!command.help.is_empty(),"{}",command.operation);
        assert!(response["x-mrc-operation-results"].get(command.operation).is_some());
        jsonschema::validator_for(&command.request_schema()).unwrap();
    }
}

#[test]
fn page_cursor_is_required_but_nullable_in_the_owner_schema() {
    let schema=schemas::generated::<state::Page<String>>();
    let validator=jsonschema::validator_for(&schema).unwrap();
    for cursor in [Value::Null,json!("last-id")] {
        let value=json!({"entries":[],"next_after_id":cursor});
        assert!(validator.is_valid(&value));
        serde_json::from_value::<state::Page<String>>(value).unwrap();
    }
    for value in [json!({"entries":[]}),json!({"entries":[],"next_after_id":37})] {
        assert!(!validator.is_valid(&value));
        assert!(serde_json::from_value::<state::Page<String>>(value).is_err());
    }
}

#[test]
fn run_live_capabilities_are_projected_from_its_consumer_schema_not_host() {
    use mrc_discovery_protocol::interfaces::run::RuntimeControl;
    let description=mrc_discovery_protocol::interfaces::run::live_description();
    let commands=description.commands().unwrap();
    let names:std::collections::BTreeSet<_>=commands.iter().map(|c|c.operation).collect();
    assert_eq!(names,std::collections::BTreeSet::from(["pause","resume","scratch","steering","set_reasoning_effort"]));
    description.validate().unwrap();
    for command in &commands {
        assert!(!command.help.is_empty());
        let validator=jsonschema::validator_for(&command.request_schema()).unwrap();
        let payload=match command.operation {
            "steering"=>json!({"type":"steering","text":"continue"}),
            "set_reasoning_effort"=>json!({"type":"set_reasoning_effort","effort":"high"}),
            name=>json!({"type":name}),
        };
        assert_eq!(description.response_bound(command.operation).unwrap().is_some(),command.operation=="scratch");
        assert!(validator.is_valid(&payload));
        assert!(!validator.is_valid(&json!({"type":"unknown"})));
        assert!(!validator.is_valid(&json!({"type":"steering","text":"continue","extra":true})));
        serde_json::from_value::<RuntimeControl>(payload).unwrap().validate().unwrap();
    }
}

#[test]
fn mailbox_discovery_has_no_central_operation_registry() {
    let description=mrc_discovery_protocol::interfaces::mailbox::LiveDescription{response:None,max_response_bytes:None,component:"future".into(),interface:"future-control".into(),version:1,schema:json!({"oneOf":[{
        "type":"object","description":"Future owner's help","x-mrc-command":true,"x-mrc-outcome":"receipt_only",
        "properties":{"type":{"const":"future_live_operation"}}}]})};
    assert_eq!(description.commands().unwrap()[0].operation,"future_live_operation");
    let malformed=mrc_discovery_protocol::interfaces::mailbox::LiveDescription{schema:json!(false),..description};
    assert!(malformed.validate().is_err());
}

#[test]
fn old_endpoint_configuration_is_unchanged_when_no_client_is_supplied() {
    let value=base_endpoint();
    let endpoint:Endpoint=serde_json::from_value(value.clone()).unwrap();
    endpoint.validate().unwrap();
    assert!(endpoint.client.is_none());
    assert_eq!(serde_json::to_value(endpoint.client_endpoint()).unwrap(),value);
}

#[test]
fn client_selection_is_explicit_nonrecursive_and_preserves_the_execution_route() {
    let mut value=base_endpoint();
    value["client"]=json!({"command":"/client-visible/state","args":["invoke"],
        "ssh":{"ssh_binary":"/usr/bin/ssh","config_file":"/client/ssh.conf","destination":"remote"},
        "discovery":{"args":["describe","--json"],"invocation":["invoke"]}});
    let endpoint:Endpoint=serde_json::from_value(value.clone()).unwrap();
    endpoint.validate().unwrap();
    let selected=endpoint.client_endpoint();
    assert!(selected.client.is_none());
    assert_eq!(serde_json::to_value(selected).unwrap(),value["client"]);
    assert_eq!(serde_json::to_value(&endpoint).unwrap(),value);
    assert_eq!(endpoint.command.to_str().unwrap(),"/remote-local/mrc-state");
}

#[test]
fn invalid_client_routes_cannot_silently_turn_into_execution_defaults() {
    let schema=schemas::generated::<Endpoint>();
    let validator=jsonschema::validator_for(&schema).unwrap();
    for client in [Value::Null,json!({}),json!({"command":"relative","args":[]}),
        json!({"command":"/bin/true","args":[],"client":{"command":"/bin/true","args":[]}})] {
        let mut value=base_endpoint(); value["client"]=client;
        let decoded=serde_json::from_value::<Endpoint>(value.clone());
        assert!(decoded.is_err() || decoded.unwrap().validate().is_err(),"{value}");
        // Absolute paths are also checked at the structural validation boundary.
        if value["client"]["command"]!="relative" { assert!(!validator.is_valid(&value),"{value}"); }
    }
    let address=schemas::generated::<Address>();
    assert!(address["properties"].get("client").is_none());
}

#[test]
fn state_describes_all_public_operations_without_a_ui_allowlist() {
    let contract=contract(state::request_schema());
    let commands=contract.commands().unwrap();
    assert_eq!(commands.len(),19);
    for name in ["scope_create","database_migrate","interaction_record","history_index","history_read"] {
        assert!(commands.iter().any(|command|command.operation==name));
    }
    for command in &commands {
        jsonschema::validator_for(&command.request_schema()).unwrap();
    }
    let command=commands.iter().find(|c|c.operation=="history_index").unwrap();
    let request=json!({"protocol":"mrc-component","version":1,
        "trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"history_index",
        "input":{"scope_id":"scope","after_ordinal":0,"through_ordinal":null,"offset":null},
        "config":{"database_path":"/remote-local/state.sqlite"}});
    let validator=jsonschema::validator_for(&command.request_schema()).unwrap();
    assert!(validator.is_valid(&request));
    assert!(state::Request::parse(request.clone()).is_ok());
    let mut invalid=request;
    invalid["operation"]=json!("interaction_record");
    assert!(!validator.is_valid(&invalid));
}

#[test]
fn other_native_protocols_are_not_reinterpreted_as_common_envelope_commands() {
    let mut native=contract(json!({}));
    native.request=mrc_discovery_protocol::interfaces::artifact::request_rule("allocate").unwrap().schema();
    // Artifact uses the common envelope; no UI exposure flag is necessary.
    assert_eq!(native.commands().unwrap()[0].operation,"allocate");
    assert_eq!(native.capabilities().unwrap().len(),1);
    native.request=json!({"type":"object","properties":{"protocol":{"const":"native-protocol"},"operation":{"const":"native"},"input":{"type":"object"}}});
    assert!(native.commands().unwrap().is_empty());
    native.request=json!({"type":"object","properties":{"operation":{"const":"native"},"input":{"type":"object"}}});
    assert!(native.commands().unwrap().is_empty());
}

#[test]
fn new_owner_commands_need_no_client_operation_registry() {
    let request=json!({"type":"object","properties":{
        "operation":{"const":"future_operation"},
        "input":{"type":"object","description":"Owner-defined help","x-mrc-command":true,"x-mrc-outcome":"receipt_only"}}});
    let contract=contract(request);
    let commands=contract.commands().unwrap();
    assert_eq!(commands[0].operation,"future_operation");
    assert_eq!(commands[0].help,"Owner-defined help");
    assert!(self::contract(json!({"type":"object"})).commands().unwrap().is_empty());
}

#[test]
fn selected_command_schema_retains_root_definitions() {
    let contract=contract(json!({"$defs":{"Input":{"type":"object","required":["target"],
        "properties":{"target":{"type":"string"}},"additionalProperties":false}},
        "oneOf":[{"type":"object","required":["operation","input"],"properties":{
            "operation":{"const":"test"},"input":{"$ref":"#/$defs/Input","x-mrc-command":true,"x-mrc-outcome":"receipt_only"}}}]}));
    let commands=contract.commands().unwrap();
    let validator=jsonschema::validator_for(&commands[0].request_schema()).unwrap();
    assert!(validator.is_valid(&json!({"operation":"test","input":{"target":"scope"}})));
    assert!(!validator.is_valid(&json!({"operation":"test","input":{}})));
}

#[test]
fn malformed_and_ambiguous_command_declarations_are_rejected() {
    let exposed=json!({"properties":{"operation":{"const":"test"},"input":{"x-mrc-command":true,"x-mrc-outcome":"receipt_only"}}});
    assert!(contract(json!({"oneOf":[exposed.clone(),exposed.clone()]})).commands().is_err());
    // The superseded exposure annotation is not an authority or filter.
    let mut invalid=exposed.clone(); invalid["properties"]["input"]["x-mrc-command"]=json!(false);
    assert_eq!(contract(invalid).commands().unwrap().len(),1);
    let mut invalid=exposed; invalid["properties"]["operation"]=json!({"enum":["one","two"]});
    assert!(contract(invalid).commands().unwrap().is_empty());
}

#[test]
fn runtime_definition_round_trip_preserves_client_routes_and_resource_configuration() {
    use mrc_discovery_protocol::interfaces::submit::RuntimeDefinition;
    let mut value:Value=serde_json::from_str(include_str!("../../setup/examples/runtime.json")).unwrap();
    let route=json!({"command":"/remote/state","args":["invoke"],"ssh":{
        "ssh_binary":"/usr/bin/ssh","config_file":"/client/ssh.conf","destination":"state-host"}});
    value["context"]["config"]["state"]["endpoint"]["client"]=route.clone();
    let runtime:RuntimeDefinition=serde_json::from_value(value.clone()).unwrap();
    let saved=serde_json::to_value(runtime).unwrap();
    assert_eq!(saved["context"]["config"]["state"]["endpoint"]["client"],route);
    assert_eq!(saved["context"]["config"]["state"]["config"],value["context"]["config"]["state"]["config"]);
    assert_eq!(saved["context"]["config"]["state"]["endpoint"]["command"],value["context"]["config"]["state"]["endpoint"]["command"]);
    let reloaded:RuntimeDefinition=serde_json::from_value(saved).unwrap();
    assert!(reloaded.context.unwrap().config.state.endpoint.client.is_some());
}

#[test]
fn context_sources_use_the_shared_endpoint_contract_and_keep_client_routes() {
    let mut value=base_endpoint(); value["client"]=json!({"command":"/client/state","args":["invoke"]});
    let source: mrc_discovery_protocol::interfaces::context::Source=serde_json::from_value(json!({
        "endpoint":value,"config":{"database_path":"/remote/state.sqlite"}
    })).unwrap();
    assert!(source.endpoint.client.is_some());
    assert_eq!(source.endpoint.command.to_str().unwrap(),"/remote-local/mrc-state");
}

#[test]
fn service_adapters_describe_public_schemas_without_ui_exposure_filters() {
    use mrc_discovery_protocol::interfaces::{tool_host,tool_broker};
    for (request,response) in [(tool_host::request_schema(true),tool_host::response_schema()),
        (tool_broker::request_schema(true),tool_broker::response_schema())] {
        let contract=contract(request);
        let commands=contract.commands().unwrap();
        assert!(!commands.is_empty());
        for command in commands {
            jsonschema::validator_for(&command.request_schema()).unwrap();
            let result=&response["x-mrc-operation-results"][command.operation];
            if result.is_object(){jsonschema::validator_for(result).unwrap();}
            else{assert!(response["properties"]["result"].is_object());}
        }
    }
    let contract=contract(tool_host::request_schema(true));
    let commands=contract.commands().unwrap();
    for operation in ["queue_status","mailbox_describe","status","live_release_submission"] {
        assert!(commands.iter().any(|c|c.operation==operation),"{operation}");
    }
    let queue_contract=crate::contract(mrc_discovery_protocol::interfaces::queue::submission_requests::<tool_host::ClientConfig>());
    let queue_commands=queue_contract.commands().unwrap();
    for operation in ["queue_create","queue_move","queue_clear"] {
        assert!(queue_commands.iter().any(|c|c.operation==operation),"Queue owns {operation}");
        assert!(!commands.iter().any(|c|c.operation==operation),"Host must not duplicate {operation}");
    }
    for operation in ["submit","submit_unit","submit_child","acquire_presence","queue_resume","queue_abandon","activity_steer","set_reasoning_effort"] {
        assert!(commands.iter().any(|c|c.operation==operation),"{operation}");
    }
}

#[test]
fn host_retirement_failure_does_not_change_confirmed_process_settlement() {
    use mrc_discovery_protocol::interfaces::host::*;
    let info=ActivityInfo{invocation_id:"12345678-1234-4234-8234-123456789abc".parse().unwrap(),
        session_id:None,state:ActivityState::Exited,live_source:None,
        result:Some(ExitStatus{exit_code:Some(0),signal:None,cancellation_requested:false,uncertain:false,code:None}),
        mailbox_retirement:Some(MailboxRetirement::Failed{code:"dependency_error".parse().unwrap(),uncertain:true})};
    info.validate().unwrap();
    let decoded:ActivityInfo=serde_json::from_value(serde_json::to_value(&info).unwrap()).unwrap();
    assert_eq!(decoded.result.unwrap().exit_code,Some(0));
    assert_eq!(decoded.mailbox_retirement,info.mailbox_retirement);
    let mut invalid=info;invalid.state=ActivityState::Running;invalid.result=None;
    assert!(invalid.validate().is_err());
}
