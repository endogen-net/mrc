//! Checked-in assets are reproducible projections, never independent definitions.
use mrc_discovery_protocol::{codec, component::{Request,Product}, message, schemas};
use mrc_wire_provider::auth;
use serde_json::{Value, json};

#[test]
fn authoritative_projections_are_valid_schemas() {
    for (name, projection) in [
        ("request", schemas::request()),
        ("product", schemas::product()),
        ("message", mrc_discovery_protocol::report::schema()),
        ("output", schemas::output()),
        ("observation", schemas::observation()),
        ("discovery", schemas::discovery()),
        ("execution", schemas::execution()),
    ] {
        jsonschema::validator_for(&projection).unwrap_or_else(|error| panic!("{name}: {error}"));
    }
}

fn decode<T: serde::de::DeserializeOwned + mrc_discovery_protocol::validation::Validate>(value: &Value) -> bool {
    codec::decode::<T>(&serde_json::to_vec(value).unwrap(), 65_536).is_ok()
}
#[test]
fn envelope_projections_match_common_decoding_rules() {
    let request = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"test","input":{},"config":{},
        "output_targets":[{"id":"test","socket_path":"/tmp/obs.sock","select":{"kinds":["diagnostic"],"components":[]}}]});
    let validator = jsonschema::validator_for(&schemas::request()).unwrap();
    assert!(validator.is_valid(&request));
    for (field,value) in [("version",json!(2)),("operation",json!("")),("input",json!([])),("config",json!(null)),
        ("request_id",json!(null)),("observation",json!(null)),("error_socket",json!({"socket_path":"relative"})),("unknown",json!(true))] {
        let mut invalid = request.clone(); invalid[field] = value;
        assert!(!decode::<Request<Value,Value>>(&invalid), "{field}");
        assert!(!validator.is_valid(&invalid), "{field}");
    }
    let validator = jsonschema::validator_for(&schemas::product()).unwrap();
    for result in [json!({}),json!({"partial":true}),json!([]),json!(null)] {
        let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":result});
        assert_eq!(validator.is_valid(&value),decode::<Product<Value>>(&value));
    }
}
#[test]
fn auth_generated_operations_and_nullable_products_match_decoding() {
    for operation in ["status", "check", "credentials", "logout"] {
        let input = if operation == "status" {json!({})} else {json!({"account_id":"account"})};
        let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":operation,"input":input,"config":{"directory":"/test/auth"}});
        let schema = auth::request_schema(operation).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&value));
        assert!(decode::<auth::Request>(&value));
        for (field,invalid_value) in [("input",json!({"bogus":true})),("operation",json!("invented")),("request_id",Value::Null),("config",json!({}))] {
            let mut invalid = value.clone(); invalid[field] = invalid_value;
            assert!(!validator.is_valid(&invalid));
            assert!(!decode::<auth::Request>(&invalid));
        }
    }
    let account = json!({"account_id":"account","client_id":"client","subject":"subject","email":null,
        "state":"authenticated","expires_at":null});
    let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{"accounts":[account]}});
    let schema = auth::product_schema("status");
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&value));
    assert!(decode::<auth::MachineProduct>(&value));
    for field in ["email","expires_at"] {
        let mut invalid = value.clone(); invalid["result"]["accounts"][0].as_object_mut().unwrap().remove(field);
        assert!(!validator.is_valid(&invalid), "{field}");
        assert!(!decode::<auth::MachineProduct>(&invalid), "{field}");
    }
}

#[test]
fn storage_operation_projections_preserve_required_nullable_evidence() {
    use mrc_wire_session::state;
    use mrc_wire_knowledge::policy;
    use mrc_wire_knowledge::understanding;
    let validator = jsonschema::validator_for(&state::request_schema()).unwrap();
    let request = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"interaction_record",
        "input":{"input":null,"execution":null,"settlement":null},"config":{"database_path":"/tmp/state.sqlite"}});
    assert!(validator.is_valid(&request));
    assert!(state::Request::parse(request.clone()).is_ok());
    for field in ["input","execution"] {
        let mut invalid = request.clone(); invalid["input"].as_object_mut().unwrap().remove(field);
        assert!(!validator.is_valid(&invalid));
        assert!(state::Request::parse(invalid).is_err());
    }
    // Shapes shared by every operation come from the common envelope projection.
    for schema in [state::request_schema(),policy::request_schema(),understanding::request_schema()] {
        jsonschema::validator_for(&schema).unwrap();
        for variant in schema["oneOf"].as_array().unwrap() {
            for field in ["protocol","version","request_id","output_targets","result_delivery"] {
                assert_eq!(variant["properties"][field], schemas::request()["properties"][field]);
            }
        }
    }
}

#[test]
fn component_narrowing_preserves_closed_message_fields_and_code_meanings() {
    let mut schema = mrc_discovery_protocol::report::header_schema();
    schema["properties"]["component"] = json!({"const":"mrc-tool-exec"});
    schema["properties"]["code"]["enum"] = json!([message::ErrorCode::Cancelled]);
    schema["properties"].as_object_mut().unwrap().remove("details");
    let validator = jsonschema::validator_for(&schema).unwrap();
    let message = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","timestamp_ms":123,"protocol":"mrc-message","version":2,"record":"report","report_id":"00000000-0000-4000-8000-000000000001","instance_id":"00000000-0000-4000-8000-000000000002","component_version":"1","facts_version":1,"facts":{},"disposition":"terminal","component":"mrc-tool-exec","level":"error",
        "code":"cancelled","message":"Stopped","outcome":"cancelled"});
    assert!(validator.is_valid(&message));
    for (field,value) in [("details",json!({})),("code",json!("credentials_invalid")),("component",json!("mrc-auth"))] {
        let mut invalid = message.clone(); invalid[field] = value;
        assert!(!validator.is_valid(&invalid),"{field}");
    }
}

#[test]
fn diagnostic_projection_and_decoder_accept_native_json_values() {
    let validator=jsonschema::validator_for(&schemas::observation()).unwrap();
    for payload in [json!({"tokens":1}),json!(null),json!([1]),json!("opaque")] {
      let value=json!({"protocol":"mrc-output","version":2,"timestamp_ms":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","target_id":"t","kind":"diagnostic","component":"mrc-turn","instance_id":"invocation","surface":"diagnostic","values":{"":payload}});
      assert_eq!(validator.is_valid(&value),true);
      assert_eq!(decode::<mrc_discovery_protocol::output::Record>(&value),true);
    }
}


#[test]
fn narrowed_diagnostics_use_the_common_envelope() {
 let schema=schemas::component_observations("mrc-state",json!({"type":"object"}));
 let validator=jsonschema::validator_for(&schema).unwrap();
 let record=json!({"protocol":"mrc-output","version":2,"timestamp_ms":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","target_id":"t","kind":"diagnostic","component":"mrc-state","instance_id":"invocation","surface":"diagnostic","values":{"":{}}});
 assert!(validator.is_valid(&record));
 for (field,value) in [("version",json!(1)),("instance_id",json!("")),("component",json!("other")),("unknown",json!(true))] {
  let mut invalid=record.clone();invalid[field]=value;assert!(!validator.is_valid(&invalid),"{field}");
 }
}


#[test]
fn turn_discovery_tracks_the_shared_invocation_and_partial_product() {
    use mrc_wire_provider::turn;
    let request = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"turn",
        "input":{"context":[{"type":"message","message":{"role":"user","content":"test"}}]},
        "config":{"credentials":{"access_token":"synthetic","expires_at":1},"settings":{
            "model":"test","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"}}});
    let validator = jsonschema::validator_for(&turn::request_schema()).unwrap();
    assert!(validator.is_valid(&request)); assert!(decode::<turn::Request>(&request));
    for (field,value) in [("operation",json!("other")),("version",json!(2)),("request_id",json!(null))] {
        let mut invalid = request.clone(); invalid[field] = value;
        assert!(!validator.is_valid(&invalid)); assert!(!decode::<turn::Request>(&invalid));
    }
    let mut invalid = request; invalid["config"]["settings"]["model"] = json!("");
    assert!(!validator.is_valid(&invalid)); assert!(!decode::<turn::Request>(&invalid));
    let validator = jsonschema::validator_for(&turn::product_schema()).unwrap();
    let mut product = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{"result_complete":false,"turn":{"provider_completed":true}}});
    assert!(validator.is_valid(&product)); assert!(decode::<turn::Product>(&product));
    product["result"]["turn"]["provider_completed"] = json!(false);
    assert!(!validator.is_valid(&product)); assert!(!decode::<turn::Product>(&product));
}

#[test]
fn exec_parameter_schema_is_projected_from_the_shared_arguments() {
    use mrc_wire_shell::tool_exec;
    let validator = jsonschema::validator_for(&tool_exec::arguments_schema()).unwrap();
    let arguments = json!({"command":"true","cwd":"/tmp","timeout_seconds":1,"max_output_bytes":1});
    assert!(validator.is_valid(&arguments)); assert!(decode::<tool_exec::Arguments>(&arguments));
    for (field,value) in [("command",json!("")),("cwd",json!("relative")),("timeout_seconds",json!(-1)),("max_output_bytes",json!(1048577)),("extra",json!(true))] {
        let mut invalid = arguments.clone(); invalid[field] = value;
        assert!(!validator.is_valid(&invalid)); assert!(!decode::<tool_exec::Arguments>(&invalid));
    }
    assert_eq!(tool_exec::request_schema("exec")["properties"]["input"], tool_exec::arguments_schema());
    let mut unlimited = arguments.clone(); unlimited["timeout_seconds"] = json!(0);
    assert!(validator.is_valid(&unlimited)); assert!(decode::<tool_exec::Arguments>(&unlimited));
    unlimited.as_object_mut().unwrap().remove("timeout_seconds");
    assert!(validator.is_valid(&unlimited)); assert!(decode::<tool_exec::Arguments>(&unlimited));
    for schema in [mrc_wire_execute::execute::product_schema(),mrc_wire_session::run::product_schema()] {
        jsonschema::validator_for(&schema).unwrap();
        assert_eq!(schema["properties"]["protocol"], schemas::product()["properties"]["protocol"]);
    }
}

#[test]
fn artifact_and_tool_products_reuse_shared_shape_projections() {
    use mrc_wire_artifact::artifact;
    use mrc_wire_shell::tool_exec;
    for operation in [None,Some("allocate"),Some("index"),Some("refresh"),Some("retrieve"),Some("artifact_retrieve"),Some("describe_tools")] {
        jsonschema::validator_for(&artifact::response_schema(operation)).unwrap();
    }
    let schema = artifact::response_schema(Some("allocate"));
    let validator = jsonschema::validator_for(&schema).unwrap();
    let product = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{
        "artifact_id":"00000000-0000-4000-8000-000000000001","directory":"/tmp/artifact","root_created":true}});
    assert!(validator.is_valid(&product));
    let mut invalid = product; invalid["result"]["root_created"] = json!("yes");
    assert!(!validator.is_valid(&invalid));
    let partial = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{"result_complete":false,"index_published":true,"metadata_durable":false}});
    assert!(validator.is_valid(&partial));
    for operation in ["exec","describe_tools"] {
        let schema = tool_exec::response_schema(operation);
        jsonschema::validator_for(&schema).unwrap();
        assert_eq!(schema["properties"]["protocol"], schemas::product()["properties"]["protocol"]);
    }
    let schema = tool_exec::configuration_schema("exec");
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&json!({})));
    assert!(validator.is_valid(&json!({"capture_directory":null})));
    assert!(validator.is_valid(&json!({"capture_directory":"/tmp/capture"})));
    assert!(!validator.is_valid(&json!({"capture_directory":"relative"})));
}

#[test]
fn understanding_tool_discovery_projects_its_parser_and_common_envelopes() {
    use mrc_wire_knowledge::tool_understanding as tool;
    let schema = tool::request_schema();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for (operation, input, config) in [
        ("describe_tools", json!({}), json!({})),
        ("understanding_current", json!({}), json!({"runtime_gate":{"adapter_binary":"/tmp/mrc-runtime-invoke","socket_path":"/tmp/gate.sock"},"database_path":"/tmp/understanding.sqlite","scope_id":"scope"})),
        ("understanding_publish", json!({"content":"summary"}), json!({"runtime_gate":{"adapter_binary":"/tmp/mrc-runtime-invoke","socket_path":"/tmp/gate.sock"},"database_path":"/tmp/understanding.sqlite","scope_id":"scope","coverage":{"through_ordinal":0,"through_interaction_id":null},"expected_revision":0})),
    ] {
        let request = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":operation,"input":input,"config":config});
        assert!(validator.is_valid(&request), "{operation}: {request}");
        assert!(tool::Request::parse(request.clone()).is_ok());
        for (field,value) in [("request_id",json!(null)),("observation",json!({"socket_path":"relative"})),("error_socket",json!(null)),("extra",json!(true))] {
            let mut invalid = request.clone(); invalid[field] = value;
            assert!(!validator.is_valid(&invalid), "{operation}: {field}");
            assert!(tool::Request::parse(invalid).is_err(), "{operation}: {field}");
        }
    }
    for variant in schema["oneOf"].as_array().unwrap() {
        for field in ["protocol","version","request_id","output_targets","result_delivery"] {
            assert_eq!(variant["properties"][field], schemas::request()["properties"][field]);
        }
    }
    let schema = tool::response_schema();
    jsonschema::validator_for(&schema).unwrap();
    assert_eq!(schema["properties"]["request_id"], schemas::product()["properties"]["request_id"]);
}

#[test]
fn context_rules_narrow_common_envelopes_without_redefining_them() {
    use mrc_wire_context::context;
    let schema = context::request_schema();
    jsonschema::validator_for(&schema).unwrap();
    for field in ["protocol","version","request_id"] {
        assert_eq!(schema["properties"][field], schemas::request()["properties"][field]);
    }
    let response = context::response_schema();
    jsonschema::validator_for(&response).unwrap();
    for field in ["protocol","version","request_id"] {
        assert_eq!(response["properties"][field], schemas::product()["properties"][field]);
    }
    let rule=&schema["properties"]["output_targets"];
    assert!(context::conforms(&json!([]),rule));
    assert!(!context::conforms(&json!(null),rule));
}

#[test]
fn active_storage_products_project_required_nullable_records() {
    use mrc_wire_session::state;
    use mrc_wire_knowledge::policy;
    let schema = state::response_schema();
    let interaction = json!({"interaction":{"actor":{"kind":"user"},"id":"i","scope_id":null,"ordinal":null,
        "input":null,"execution":null,"lifecycle":"pending","outcome":null,
        "conversation":null,"response":null,"legacy":null,"created_at":"now","finalized_at":null,"evidence":[]}});
    let validator = jsonschema::validator_for(&schema["x-mrc-operation-results"]["interaction_get"]).unwrap();
    assert!(validator.is_valid(&interaction), "{:?}", validator.iter_errors(&interaction).map(|error| error.to_string()).collect::<Vec<_>>());
    assert!(state::interaction_result(interaction.clone()).is_ok());
    let mut associated = interaction.clone();
    associated["interaction"]["scope_id"] = json!("scope");
    associated["interaction"]["ordinal"] = json!(1);
    associated["interaction"]["lifecycle"] = json!("settled");
    associated["interaction"]["outcome"] = json!("completed");
    associated["interaction"]["conversation"] = json!([]);
    associated["interaction"]["finalized_at"] = json!("later");
    assert!(validator.is_valid(&associated));
    assert!(state::interaction_result(associated).is_ok());
    for field in ["scope_id","ordinal","outcome","input","execution","conversation","response","legacy","finalized_at"] {
        let mut invalid = interaction.clone(); invalid["interaction"].as_object_mut().unwrap().remove(field);
        assert!(!validator.is_valid(&invalid), "{field}");
        assert!(state::interaction_result(invalid).is_err(), "{field}");
    }
    let history = &schema["x-mrc-operation-results"]["history_read"];
    let validator = jsonschema::validator_for(history).unwrap();
    assert!(validator.is_valid(&json!({"scope_id":"scope","entries":[],"through_ordinal":0,"next_after_ordinal":null})));
    assert!(!validator.is_valid(&json!({"scope_id":"scope","entries":[],"through_ordinal":0})));
    let schema = policy::response_schema();
    let validator = jsonschema::validator_for(&schema["x-mrc-operation-results"]["document_get"]).unwrap();
    let document = json!({"document":{"document_id":"p","revision":1,"title":"Policy","content":"text","created_at":"now"}});
    assert!(validator.is_valid(&document));
    assert!(policy::document_result(document).is_ok());
    assert!(!validator.is_valid(&json!({"document":{"document_id":"p","revision":"1","title":"Policy","content":"text","created_at":"now"}})));
}

#[test]
fn artifact_batch_request_schema_matches_normalization() {
    use mrc_wire_artifact::artifact;
    let item=json!({"store_root":"/store","artifact_id":"00000000-0000-4000-8000-000000000001","relative_path":"response","offset":0,"max_bytes":4096});
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"artifact_retrieve_many","input":{"items":[item]},"config":{}});
    let validator=jsonschema::validator_for(&artifact::request_rule("artifact_retrieve_many").unwrap().schema()).unwrap();
    for count in [0,1,12,16,17] {
        let mut r=request.clone();r["input"]["items"]=json!(vec![item.clone();count]);
        assert_eq!(validator.is_valid(&r),(1..=16).contains(&count));
        assert_eq!(artifact::parse(r).is_ok(),(1..=16).contains(&count));
    }
    for (field,value) in [("max_bytes",json!(0)),("max_bytes",json!(4097)),("relative_path",json!("../x")),("artifact_id",json!("bad")),("offset",json!(-1))] {
        let mut r=request.clone();r["input"]["items"][0][field]=value;
        // Byte-path traversal is checked by normalization, as for the single reader.
        if field!="relative_path" {assert!(!validator.is_valid(&r),"{field}");}
        assert!(artifact::parse(r).is_err(),"{field}");
    }
}
#[test]
fn artifact_batch_product_schemas_cover_nullable_errors_and_cancelled_prefixes() {
    use mrc_wire_artifact::artifact;
    let row=json!({"position":0,"artifact_id":"00000000-0000-4000-8000-000000000001","offset":0,"bytes_read":2,"encoding":"utf8","data":"ok","eof":true,"truncated":false,"read_error":null});
    let mut result=json!({"complete":true,"requested_items":1,"items":[row]});
    let schema=artifact::response_schema(Some("artifact_retrieve_many"));
    let validator=jsonschema::validator_for(&schema).unwrap();
    let product=|r:Value|json!({"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","result":r});
    assert!(validator.is_valid(&product(result.clone())),"{:?}",validator.iter_errors(&product(result.clone())).collect::<Vec<_>>());
    assert!(artifact::validate_result("artifact_retrieve_many",result.clone()).is_ok());
    for field in ["encoding","data","eof","read_error"] {
        let mut r=result.clone();r["items"][0].as_object_mut().unwrap().remove(field);
        assert!(!validator.is_valid(&product(r.clone())),"{field}");
        assert!(artifact::validate_result("artifact_retrieve_many",r).is_err(),"{field}");
    }
    result["complete"]=json!(false);
    for field in ["encoding","data","eof"] {result["items"][0][field]=Value::Null;}
    result["items"][0]["bytes_read"]=json!(0);
    result["items"][0]["read_error"]=json!({"code":"not_found","message":"not found","facts":{}});
    assert!(validator.is_valid(&product(result.clone())));
    assert!(artifact::validate_result("artifact_retrieve_many",result).is_ok());
    for items in [json!([]),json!([row])] {
        let r=json!({"result_complete":false,"complete":false,"requested_items":2,"items":items});
        assert!(validator.is_valid(&product(r)));
    }
}
#[test]
fn artifact_result_id_and_encoding_constraints_match_validation() {
    use mrc_wire_artifact::artifact;
    let id = "00000000-0000-4000-8000-000000000001";
    let index = json!({"artifact_id":id,"index_published":true,
        "index":{"version":1,"complete":true,"preview_options":null,"entries":[],"issues":[]},
        "symlinks":{"version":1,"links":[]}});
    let read = json!({"artifact_id":id,"encoding":"base64","data":"","bytes_read":0,"offset":0,
        "eof":true,"truncated":false,"read_error":null});
    for (operation, result) in [("allocate",json!({"artifact_id":id,"directory":"/store/artifact","root_created":false})),
        ("index",index.clone()),("refresh",index),("retrieve",read.clone()),("artifact_retrieve",read)] {
        let schema = artifact::response_schema(Some(operation));
        let validator = jsonschema::validator_for(&schema).unwrap();
        let product = |result| json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":result});
        assert!(validator.is_valid(&product(result.clone())), "{operation}");
        assert!(artifact::validate_result(operation,result.clone()).is_ok());
        for bad_id in ["garbage", "00000000-0000-1000-8000-000000000001", "AAAAAAAA-0000-4000-8000-000000000001"] {
            let mut bad = result.clone(); bad["artifact_id"] = json!(bad_id);
            assert!(!validator.is_valid(&product(bad.clone())), "{operation}: {bad_id}");
            assert!(artifact::validate_result(operation,bad).is_err());
        }
        if result.get("encoding").is_some() {
            let mut bad = result; bad["encoding"] = json!("utf8");
            assert!(!validator.is_valid(&product(bad.clone())));
            assert!(artifact::validate_result(operation,bad).is_err());
        }
    }
}

#[test]
fn state_database_status_contract_is_strict() {
    use mrc_wire_session::state;
    let validator = jsonschema::validator_for(&state::request_schema()).unwrap();
    let request = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"database_status","input":{},"config":{"database_path":"/tmp/state.sqlite"}});
    assert!(validator.is_valid(&request));
    assert!(state::Request::parse(request.clone()).is_ok());
    let mut invalid = request; invalid["input"]["create_only"] = json!(true);
    assert!(!validator.is_valid(&invalid));
    assert!(state::Request::parse(invalid).is_err());
    let response = state::response_schema();
    let validator = jsonschema::validator_for(&response["x-mrc-operation-results"]["database_status"]).unwrap();
    assert!(validator.is_valid(&json!({"exists":true})));
    assert!(validator.is_valid(&json!({"exists":false})));
    assert!(!validator.is_valid(&json!({})));
}
