use mrc_wire_session::goal::Resources;
use mrc_wire_host::{host::{self,Command}, queue::{self,CollectionChange}};
use mrc_wire_routing::{tool_queue, tool_runtime};
use mrc_discovery_protocol::validation::Validate;
use serde_json::json;
const ID:&str="12345678-1234-4234-8234-123456789abc";
#[test]
fn goal_associations_are_references_with_an_optional_unnamed_default(){
 let old:Resources=serde_json::from_value(json!({"queue_id":"default","flow_ids":[],"cron_ids":[]})).unwrap();old.validate().unwrap();assert!(old.queue_ids.is_empty());
 let refs:Resources=serde_json::from_value(json!({"queue_id":"default","queue_ids":["todo","later"],"flow_ids":[],"cron_ids":[]})).unwrap();refs.validate().unwrap();
 for mut refs in [json!({"queue_id":"default","queue_ids":["default"]}),json!({"queue_ids":["todo","todo"]}),json!({"queue_ids":[""]})]{refs["flow_ids"]=json!([]);refs["cron_ids"]=json!([]);assert!(serde_json::from_value::<Resources>(refs).unwrap().validate().is_err());}
}
#[test]
fn transfer_tool_requires_explicit_policy_and_stable_item_selection(){
 let input=json!({"source_queue_id":"todo","destination_queue_id":"default","selection":{"kind":"all"},"destination_policy":"require_empty"});
 for policy in ["require_empty","append"]{let mut value=input.clone();value["destination_policy"]=json!(policy);let action:tool_queue::Action=serde_json::from_value(json!({"operation":"queue_move","input":value})).unwrap();action.validate().unwrap();}
 for key in ["source_queue_id","destination_queue_id","selection","destination_policy"]{let mut bad=input.clone();bad.as_object_mut().unwrap().remove(key);assert!(serde_json::from_value::<tool_queue::Action>(json!({"operation":"queue_move","input":bad})).is_err());}
 let action:tool_queue::Action=serde_json::from_value(json!({"operation":"queue_move","input":{"source_queue_id":"a","destination_queue_id":"b","selection":{"kind":"items","item_ids":[ID,ID]},"destination_policy":"append"}})).unwrap();assert!(action.validate().is_err());
 let mut bad=input;bad["goal_id"]=json!("organizer");assert!(serde_json::from_value::<tool_queue::Action>(json!({"operation":"queue_move","input":bad})).is_err());
}
#[test]
fn metadata_bounds_name_validation_and_result_receipts(){
 for name in [None,Some("todo"),Some("Later-2")]{queue::collection_name(name).unwrap();}for name in ["","@todo","hello world","/path"]{assert!(queue::collection_name(Some(name)).is_err());}
 let mut result=tool_runtime::RuntimeResult::default();result.queue_change=Some(CollectionChange::Transferred{source_queue_id:"a".into(),destination_queue_id:"b".into(),items:vec![queue::MovedItem{item_id:ID.parse().unwrap(),source_number:3,destination_number:1}]});result.validate().unwrap();
 if let Some(CollectionChange::Transferred{items,..})=&mut result.queue_change{items[0].source_number=0;}assert!(result.validate().is_err());
 let command=Command::QueueData{command:queue::SubmissionCommand::QueueCollections{queue_ids:vec![]}};let request=host::Request{protocol:host::HostProtocol::MrcHost,version:host::VERSION,request_id:ID.parse().unwrap(),trace_id:ID.parse().unwrap(),command};assert!(request.validate().is_err());
}
#[test]
fn ordinary_tool_discovery_exposes_collection_operations(){
 let tools=tool_queue::schema_definitions(false);for name in ["queue_create","queue_collections","queue_rename","queue_move","queue_clear"]{let (_,schema,_,_)=tools.iter().find(|t|t.0==name).unwrap();assert_eq!(schema["type"],"object");assert_eq!(schema["additionalProperties"],false);}
}

#[test]
fn queue_contract_is_separate_from_host_commands_and_schema_derived(){
 use mrc_wire_management::tool_host::ClientConfig;
 let own=queue::submission_requests::<ClientConfig>();
 let hosted=host::command_requests::<ClientConfig>();
 let own_names:Vec<_>=own["oneOf"].as_array().unwrap().iter().map(|v|v["properties"]["operation"]["const"].as_str().unwrap()).collect();
 assert_eq!(own_names,vec!["queue_create","queue_collections","queue_rename","queue_move","queue_clear","queue_read","queue_delete","queue_restore","queue_replace","queue_reserve","queue_check_reservations","queue_activate","queue_complete","queue_release","queue_contains_origin"]);
 for variant in hosted["oneOf"].as_array().unwrap(){assert!(!own_names.contains(&variant["properties"]["operation"]["const"].as_str().unwrap()));}
 let response=queue::submission_response_schema();
 for name in own_names{assert!(response["x-mrc-operation-results"][name].is_object());}
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":ID,"operation":"queue_move","input":{"source_queue_id":"a","destination_queue_id":"b","selection":{"kind":"all"},"destination_policy":"require_empty"},"config":{"host_socket_path":"/tmp/host.sock"}});
 let validator=jsonschema::validator_for(&own).unwrap();
 assert!(validator.is_valid(&request));
 let mut bad=request;bad["input"]["destination_policy"]=json!("fallback");assert!(!validator.is_valid(&bad));
}

#[test]
fn hosted_queue_requests_are_not_exposed_as_host_owned_or_model_host_tools(){
 use mrc_wire_management::tool_host;
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":ID,"operation":"queue_create","input":{"name":"todo"},"config":{"host_socket_path":"/tmp/host.sock"}});
 let parsed=tool_host::Request::parse(request.clone(),true).unwrap();
 assert!(matches!(parsed.operation,tool_host::Operation::Service(Command::QueueData{command:queue::SubmissionCommand::QueueCreate{..}},_)));
 assert!(tool_host::Request::parse(request.clone(),false).is_err());
 let mut bad=request;bad["input"]["operation"]=json!("queue_clear");assert!(tool_host::Request::parse(bad,true).is_err());
}

#[test]
fn queue_owner_checks_reply_kind_identity_and_revision(){
 use queue::{SubmissionCommand as C,SubmissionResult as R,Collection};
 let rename=C::QueueRename{queue_id:"a".into(),name:Some("later".into()),expected_revision:2};
 let c=Collection{queue_id:"a".into(),name:Some("later".into()),revision:3,live_count:0};
 let result=R::Collections{collections:vec![c.clone()]};rename.validate_result(&result).unwrap();
 let schema=queue::submission_response_schema();
 assert!(jsonschema::validator_for(&schema["x-mrc-operation-results"]["queue_rename"]).unwrap().is_valid(&serde_json::to_value(&result).unwrap()));
 let mut stale=c.clone();stale.revision=2;assert!(rename.validate_result(&R::Collections{collections:vec![stale]}).is_err());
 let mut wrong=c;wrong.queue_id="b".into();assert!(rename.validate_result(&R::Collections{collections:vec![wrong]}).is_err());
 assert!(rename.validate_result(&R::Created{queue_id:"a".into()}).is_err());
 let clear=C::QueueClear{queue_id:"a".into()};
 assert!(clear.validate_result(&R::Changed{result:CollectionChange::Cleared{queue_id:"b".into(),removed_count:0}}).is_err());
}
