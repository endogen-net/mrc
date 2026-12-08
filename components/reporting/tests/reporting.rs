use mrc_reporting::{Reporter,report::*,Redactor};
use std::{io::{self,Write},sync::{Arc,Mutex}};
use base64::{Engine,engine::general_purpose::STANDARD};
use sha2::{Sha256,Digest};
#[derive(Clone)]struct Sink(Arc<Mutex<Vec<u8>>>);
impl Write for Sink{fn write(&mut self,b:&[u8])->io::Result<usize>{let n=b.len().min(7);self.0.lock().unwrap().extend_from_slice(&b[..n]);Ok(n)}fn flush(&mut self)->io::Result<()>{Ok(())}}
#[test]
fn live_projection_carries_settlement_but_not_archived_evidence() {
 use protocol::message::{ErrorOutcome,Settlement};
 let context=Reporter::with_writer("test-owner","test",std::io::sink()).context(None,None,None);
 let mut report=context.header(Level::Error,Disposition::Terminal,"operation_failed","Safe owner explanation",serde_json::json!({"credential":"synthetic-secret"}).as_object().unwrap().clone()).unwrap();
 report.outcome=Some(ErrorOutcome::Failed);report.settlement=Some(Settlement::Uncertain);
 report.causes=Some(vec!["550e8400-e29b-41d4-a716-446655440000".into()]);
 let live=mrc_reporting::projection(&report);
 assert_eq!(live["settlement"],"uncertain");assert_eq!(live["report_id"],report.report_id);
 assert_eq!(live["message"],"Safe owner explanation");
 assert!(live.get("facts").is_none());assert!(live.get("causes").is_none());
 assert!(!live.to_string().contains("synthetic-secret"));
 report.settlement=None;assert!(mrc_reporting::projection(&report).get("settlement").is_none());
}
#[test]
fn binary_attachment_frames_round_trip_and_report_is_nonterminal(){
 let bytes=Arc::new(Mutex::new(vec![]));let reporter=Reporter::with_writer("fixture","1",Sink(bytes.clone()));
 let ctx=reporter.context(None,None,None);let mut header=ctx.header(Level::Error,Disposition::Observation,"attempt_failed","Failed attempt",Default::default()).unwrap();
 header.attachments=Some(vec![Attachment{name:"body".into(),source:"test.body".into(),media_type:"application/octet-stream".into(),representation:Representation::ObservedBytes,transformations:None}]);
 let data:Vec<u8>=(0..150_000).map(|n|(n%256)as u8).collect();
 let mut report=ctx.emit(header).unwrap();let mut attachment=report.attachment("body").unwrap();attachment.write_all(&data).unwrap();attachment.finish(true,EndedBy::Eof,Some(data.len()as u64)).unwrap();
 let all=bytes.lock().unwrap();let mut restored=vec![];let mut ends=0;
 for line in all.split_inclusive(|b|*b==b'\n'){assert!(line.len()<=FRAME_BYTES);let f:Frame=protocol::codec::decode(&line[..line.len()-1],FRAME_BYTES-1).unwrap();match f{Frame::Evidence(e)=>{assert_eq!(e.offset,restored.len()as u64);restored.extend(STANDARD.decode(e.data_base64).unwrap());},Frame::End(e)=>{assert_eq!(e.sha256,format!("{:x}",Sha256::digest(&restored)));ends+=1;},Frame::Report(r)=>assert_eq!(r.disposition,Disposition::Observation)}}
 assert_eq!(restored,data);assert_eq!(ends,1);
}
#[test]
fn redaction_matches_every_split_and_overlapping_prefixes(){
 for split in 0..=17{let mut r=Redactor::new(vec![b"secret".to_vec(),b"secret-long".to_vec()]).unwrap();let mut out=vec![];let b=b"aa-secret-long-zz";let split=split.min(b.len());r.push(&b[..split],&mut out).unwrap();r.push(&b[split..],&mut out).unwrap();r.finish(&mut out).unwrap();assert_eq!(out,b"aa-[credential omitted]-zz");}
}
#[test]
fn writer_serializes_concurrent_frames(){
 let bytes=Arc::new(Mutex::new(vec![]));let r=Reporter::with_writer("fixture","1",Sink(bytes.clone()));
 std::thread::scope(|s|for _ in 0..8{let r=r.clone();s.spawn(move||for _ in 0..32{let c=r.context(None,None,None);let h=c.header(Level::Warning,Disposition::Observation,"changed","Revision changed",Default::default()).unwrap();let _=c.emit(h).unwrap();});});
 let all=bytes.lock().unwrap();assert_eq!(all.split(|b|*b==b'\n').filter(|b|!b.is_empty()).map(|b|protocol::codec::decode::<Frame>(b,FRAME_BYTES-1).unwrap()).count(),256);
}
#[test]
fn oversized_facts_use_evidence_without_shortening(){
 let bytes=Arc::new(Mutex::new(vec![]));let r=Reporter::with_writer("fixture","1",Sink(bytes.clone()));let c=r.context(None,None,None);
 let facts=serde_json::json!({"native": "x".repeat(100_000)}).as_object().unwrap().clone();let _=c.emit(c.header(Level::Error,Disposition::Observation,"failed","Failed",facts.clone()).unwrap()).unwrap();
 let all=bytes.lock().unwrap();let mut data=vec![];for line in all.split(|b|*b==b'\n').filter(|b|!b.is_empty()){let f:Frame=protocol::codec::decode(line,FRAME_BYTES-1).unwrap();if let Frame::Evidence(e)=f{data.extend(STANDARD.decode(e.data_base64).unwrap());}}
 assert_eq!(serde_json::from_slice::<serde_json::Value>(&data).unwrap(),serde_json::Value::Object(facts));
}

#[test]
fn json_escaped_credentials_are_redacted_at_every_source_split(){
 for source in [br#"{"message":"prefix s\u0065cr\u0065t suffix"}"#.as_slice(),br#"{"arguments":"{\"token\":\"s\\u0065cret\"}"}"#.as_slice()]{
  for split in 0..=source.len(){let mut redactor=Redactor::json_strings(vec![b"secret".to_vec()]).unwrap();let mut bytes=Vec::new();redactor.push(&source[..split],&mut bytes).unwrap();redactor.push(&source[split..],&mut bytes).unwrap();redactor.finish(&mut bytes).unwrap();let text=String::from_utf8(bytes).unwrap();assert!(text.contains("[credential omitted]"),"{text}");assert!(!text.contains("s\\u0065cr"));}
 }
 let source=br#"{"message":"unchanged \u0061 and malformed \u0"}"#;
 let mut redactor=Redactor::json_strings(vec![b"secret".to_vec()]).unwrap();let mut bytes=Vec::new();for chunk in source.chunks(1){redactor.push(chunk,&mut bytes).unwrap();}redactor.finish(&mut bytes).unwrap();assert_eq!(bytes,source);
}
#[test]
fn rejected_credential_product_excludes_value_but_retains_location(){
 let bytes=Arc::new(Mutex::new(vec![]));let context=Reporter::with_writer("caller","1",Sink(bytes.clone())).context(None,None,None);
 let source=br#"{"protocol":"mrc-component","version":"synthetic-secret","trace_id":"00000000-0000-4000-8000-000000000000","result":{}}"#;
 let error=protocol::codec::decode_detailed::<protocol::component::Product<serde_json::Value>>(source,4096).unwrap_err();
 context.rejected_product(ObservationRef{observation_id:mrc_reporting::fresh_id(),component:Some("mrc-auth".into()),request_id:Some(mrc_reporting::fresh_id())},&error,None).unwrap();
 let bytes=bytes.lock().unwrap();let text=std::str::from_utf8(&bytes).unwrap();assert!(!text.contains("synthetic-secret"));let header:serde_json::Value=serde_json::from_slice(&bytes).unwrap();assert_eq!(header["facts"]["validation"]["category"],"Data");assert!(header["facts"]["source_excluded"].is_object());assert!(header.get("attachments").is_none());
}

#[test]
fn rejected_provider_product_keeps_permitted_bytes_and_redacts_native_values(){
 let sink=Arc::new(Mutex::new(vec![]));let context=Reporter::with_writer("caller","1",Sink(sink.clone())).context(None,None,None);
 let source=br#"{"protocol":"mrc-component","version":"s\u0065cret","trace_id":"00000000-0000-4000-8000-000000000000","result":{"body":"permitted explanation"}}"#;
 let error=protocol::codec::decode_detailed::<protocol::component::Product<serde_json::Value>>(source,4096).unwrap_err();
 context.rejected_product_with_secrets(ObservationRef{observation_id:mrc_reporting::fresh_id(),component:Some("mrc-turn".into()),request_id:Some(mrc_reporting::fresh_id())},&error,Some((source,protocol::report::EndedBy::Eof)),&[b"secret".to_vec()]).unwrap();
 let frames=sink.lock().unwrap();let mut restored=Vec::new();let mut end=None;
 for line in frames.split(|b|*b==b'\n').filter(|line|!line.is_empty()){
  match protocol::codec::decode::<Frame>(line,FRAME_BYTES-1).unwrap(){
   Frame::Report(header)=>{assert!(!serde_json::to_string(&header.facts).unwrap().contains("secret"));assert!(header.attachments.unwrap()[0].transformations.is_some());},
   Frame::Evidence(chunk)=>restored.extend(STANDARD.decode(chunk.data_base64).unwrap()),
   Frame::End(value)=>end=Some(value),
  }
 }
 assert_eq!(restored,br#"{"protocol":"mrc-component","version":"[credential omitted]","trace_id":"00000000-0000-4000-8000-000000000000","result":{"body":"permitted explanation"}}"#);
 let end=end.unwrap();assert_eq!(end.source_bytes_observed,Some(source.len()as u64));assert_eq!(end.sha256,format!("{:x}",Sha256::digest(&restored)));
}

#[test]
fn rejected_product_preserves_observed_source_termination(){
 for ended_by in [EndedBy::Eof,EndedBy::SourceLimit,EndedBy::Cancelled,EndedBy::ReadFailure,EndedBy::Unavailable] {
  let sink=Arc::new(Mutex::new(vec![]));let context=Reporter::with_writer("caller","1",Sink(sink.clone())).context(None,None,None);
  let source=br#"{"partial":"#;
  let error=protocol::codec::decode_detailed::<protocol::component::Product<serde_json::Value>>(source,4096).unwrap_err();
  context.rejected_product(ObservationRef{observation_id:mrc_reporting::fresh_id(),component:Some("dependency".into()),request_id:None},&error,Some((source,ended_by.clone()))).unwrap();
  let frames=sink.lock().unwrap();let mut end=None;
  for line in frames.split(|b|*b==b'\n').filter(|line|!line.is_empty()){
   if let Frame::End(value)=protocol::codec::decode::<Frame>(line,FRAME_BYTES-1).unwrap(){end=Some(value);}
  }
  let end=end.unwrap();assert_eq!(end.source_complete,ended_by==EndedBy::Eof);assert_eq!(end.ended_by,ended_by);
  assert_eq!(end.source_bytes_observed,Some(source.len()as u64));assert_eq!(end.bytes_emitted,source.len()as u64);
 }
}
