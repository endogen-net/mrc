use mrc_discovery_protocol::{output::*,validation::Validate};
use serde_json::{json,Value};
fn target(select:Value)->Target {serde_json::from_value(json!({"id":"viewer","socket_path":"/tmp/viewer.sock","select":select})).unwrap()}
#[test]
fn unknown_surfaces_are_valid_and_missing_fields_are_silent() {
 let t=target(json!({"kinds":["data"],"components":["future-component"],"surfaces":["future.surface"],"fields":["/not-here"]}));
 t.validate().unwrap();assert!(!t.selects_surface("mrc-turn",Kind::Data,"provider.response"));assert!(t.select.values(&json!({"usage":{}})).is_empty());
}
#[test]
fn native_values_and_escaped_paths_are_preserved() {
 let source=json!({"a/b":{"~key":[null,true,4,"x",{"future":[1,2]}]},"usage":{"new_counter":3.5}});let before=source.clone();
 let t=target(json!({"kinds":["data"],"fields":["/a~1b/~0key/0","/a~1b/~0key/4","/usage","/absent"]}));t.validate().unwrap();
 let values=t.select.values(&source);assert_eq!(values.len(),3);assert_eq!(values["/a~1b/~0key/0"],Value::Null);
 assert_eq!(values["/a~1b/~0key/4"],json!({"future":[1,2]}));assert_eq!(values["/usage"],source["usage"]);assert_eq!(source,before);
}
#[test]
fn whole_source_supports_every_json_type() {
 let t=target(json!({"kinds":["data"]}));for value in [json!(null),json!(false),json!(1.25),json!("text"),json!([1,null]),json!({"new":{}})] {assert_eq!(t.select.values(&value)[""],value);}
}
#[test]
fn malformed_selection_rejects_but_unknown_fields_do_not() {
 for fields in [json!(["plain"]),json!(["/~9"]),json!(["/a","/a"])] {assert!(target(json!({"kinds":["data"],"fields":fields})).validate().is_err());}
 assert!(target(json!({"kinds":["data"],"fields":["/unimplemented"]})).validate().is_ok());
}
#[test]
fn new_frames_support_future_data_and_old_frames_are_rejected() {
 let mut record=json!({"protocol":"mrc-output","version":2,"trace_id":"12345678-1234-4234-8234-123456789abc","timestamp_ms":0,"target_id":"t","component":"future","instance_id":"i","kind":"data","surface":"future.type","values":{"/new":[null,{"anything":false}]}});
 serde_json::from_value::<Record>(record.clone()).unwrap().validate().unwrap();record["version"]=json!(1);assert!(serde_json::from_value::<Record>(record).unwrap().validate().is_err());
}
