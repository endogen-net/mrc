use mrc_discovery_protocol as wire;
use serde_json::json;
#[test]
fn storage_replies_and_schema_enforce_common_envelope(){
 let valid=json!({"protocol":"mrc-error-store","version":1,"request_id":"00000000-0000-4000-8000-000000000001","status":"ok","result":{}});
 let schema=wire::schemas::generated::<wire::error_store::Reply>();let validator=jsonschema::validator_for(&schema).unwrap();
 for(field,value)in [("version",json!(2)),("request_id",json!("external-root")),("result",json!([])),("unknown",json!(true))]{
  let mut invalid=valid.clone();invalid[field]=value;
  assert!(wire::codec::decode::<wire::error_store::Reply>(&serde_json::to_vec(&invalid).unwrap(),4096).is_err());assert!(!validator.is_valid(&invalid),"{invalid}");
 }
 assert!(validator.is_valid(&valid));wire::codec::decode::<wire::error_store::Reply>(&serde_json::to_vec(&valid).unwrap(),4096).unwrap();
 let bad=json!({"protocol":"mrc-error-store","version":1,"request_id":"00000000-0000-4000-8000-000000000001","status":"error","error":{"code":"refused","report_id":"not-a-uuid"}});
 assert!(!validator.is_valid(&bad));assert!(wire::codec::decode::<wire::error_store::Reply>(&serde_json::to_vec(&bad).unwrap(),4096).is_err());
}
