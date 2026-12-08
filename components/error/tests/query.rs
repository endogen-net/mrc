use protocol::{error_store as api,validation::Validate};
use serde_json::{Value,json};
fn request()->Value{json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"opaque-root","operation":"list","input":{},"config":{"socket_path":"/private/errors.sock"}})}
#[test]
fn query_discovery_is_aligned_and_all_inputs_derive_from_store_operations(){
 let discovery=mrc_error::query::discovery();discovery.validate().unwrap();let query=&discovery.contracts[0];
 assert_eq!(query.invocation,["invoke"]);assert!(query.execution.as_ref().unwrap().messages.streaming);
 let variants=query.request["oneOf"].as_array().unwrap();assert_eq!(variants.len(),5);
 let names:Vec<_>=variants.iter().map(|v|v["properties"]["operation"]["const"].as_str().unwrap()).collect();
 assert_eq!(names,["list","get","get_observation","read_raw","read_evidence"]);
 assert_eq!(variants[0]["properties"]["input"]["properties"]["limit"]["maximum"],100);
 assert_eq!(variants[3]["properties"]["input"]["properties"]["length"]["maximum"],api::READ_BYTES);
 let response=query.response.as_ref().unwrap();
 assert_eq!(response["x-mrc-operation-results"],api::query_result_schemas());
 assert_eq!(discovery.contracts[1].response.as_ref().unwrap()["x-mrc-operation-results"],api::query_result_schemas());
}
#[test]
fn invalid_query_is_rejected_before_any_socket_or_correlation_admission(){
 let decode=|value:&Value|protocol::codec::decode::<protocol::component::Request<Value,api::QueryConfig>>(&serde_json::to_vec(value).unwrap(),api::REQUEST_BYTES).and_then(|request|mrc_error::query::validate(&request));
 assert!(decode(&request()).is_ok());
 for (field,value) in [("operation",json!("append")),("input",json!({"limit":101})),("input",json!({"limit":0})),("input",json!({"unknown":1})),("config",json!({"socket_path":"relative"})),("config",json!({"socket_path":"/ok","extra":1}))] {let mut bad=request();bad[field]=value;assert!(decode(&bad).is_err(),"{bad}");}
}
