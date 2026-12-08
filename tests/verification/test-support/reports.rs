//! Shared assertions for the required mrc-message/2 stream. No legacy decoder.
pub fn frames(bytes:&[u8])->Vec<serde_json::Value>{
 let mut result=Vec::new();for line in bytes.split_inclusive(|byte|*byte==b'\n'){
  assert!(line.ends_with(b"\n"),"incomplete reporting frame");
  assert!(line.len()<=super::error_test_wire::report::FRAME_BYTES,"oversized reporting frame");
  let frame:super::error_test_wire::report::Frame=super::error_test_wire::codec::decode(&line[..line.len()-1],super::error_test_wire::report::FRAME_BYTES-1).unwrap();result.push(serde_json::to_value(frame).unwrap());
 }result
}
pub fn terminal(bytes:&[u8])->serde_json::Result<serde_json::Value>{
 let frames=frames(bytes);Ok(frames.into_iter().rev().find(|frame|frame["record"]=="report"&&frame["disposition"]=="terminal").expect("terminal outcome report"))
}
pub fn headers(bytes:&[u8])->Vec<serde_json::Value>{frames(bytes).into_iter().filter(|frame|frame["record"]=="report").collect()}
pub fn header_schema(stream:&serde_json::Value)->&serde_json::Value{
 stream["anyOf"].as_array().expect("frame alternatives").iter().find(|schema|schema["properties"]["record"]["enum"]==serde_json::json!(["report"])).expect("report header schema")
}
/// Diagnostics are a bounded view of a source report, never a second copy.
pub fn assert_projections(projected:&[serde_json::Value],stderr:&[u8]){
 let reports=headers(stderr);assert!(!projected.is_empty());
 for projection in projected {
  let source=reports.iter().find(|r|r["report_id"]==projection["report_id"]).expect("projection must name an original report");
  let mut expected=serde_json::Map::new();
  for key in ["report_id","component","instance_id","level","code","message","trace_id","request_id","outcome","settlement"]{if let Some(value)=source.get(key){expected.insert(key.into(),value.clone());}}
  assert_eq!(projection,&serde_json::Value::Object(expected));
  assert!(serde_json::to_vec(projection).unwrap().len()<=4096);
 }
}
