use mrc_invocation::observation::{Observation,RetentionSelection};
use mrc_reporting::{Reporter,report::*};
use protocol::{error_store::*,observation::*};
use std::io;
use serde_json::json;
fn observer(selection:RetentionSelection)->Observation{let r=Reporter::with_writer("caller","1",io::sink());Observation::begin(Descriptor{observer:Emitter{component:"caller".into(),instance_id:mrc_reporting::instance_id().into()},boundary_kind:BoundaryKind::MrcProcess,expected:Expected{component:None,trace_id:None,request_id:None,operation:None,executable:Some("/fixture".into())},source_exclusions:vec![]},selection,r.context(None,None,None))}
fn report()->Vec<u8>{let r=Reporter::with_writer("fixture","1",io::sink());let c=r.context(None,None,None);let h=c.header(Level::Error,Disposition::Observation,"attempt_failed","Failed attempt",Default::default()).unwrap();let mut bytes=protocol::codec::encode(&Frame::Report(h),FRAME_BYTES-1).unwrap();bytes.push(b'\n');bytes}
#[test]fn failed_attempts_do_not_invent_a_terminal_failure(){let mut o=observer(RetentionSelection::disabled());o.stderr_bytes(&report());o.stderr_bytes(&report());let s=o.finish(true,json!({"exit_code":0}));assert_eq!(s.report_refs.len(),2);assert!(s.terminal_summary.is_none());assert_eq!(s.reporting_state,ReportingState::Valid);assert_eq!(s.retention_state,RetentionState::Disabled);}
#[test]fn summary_is_bounded_independently_of_report_count(){let mut o=observer(RetentionSelection::disabled());let mut total=0;for _ in 0..1000{let r=report();total+=r.len();o.stderr_bytes(&r);}let s=o.finish(true,json!({"exit_code":0}));assert_eq!(s.report_refs.len(),16);assert_eq!(s.observed_bytes,total as u64);assert_eq!(s.reporting_state,ReportingState::Valid);}
#[test]fn oversized_and_trailing_frames_have_distinct_reporting_states(){let mut o=observer(RetentionSelection::disabled());let bytes=vec![b'x';100_000];for c in bytes.chunks(333){o.stderr_bytes(c);}o.stderr_bytes(b"\n");let s=o.finish(true,json!({}));assert_eq!(s.reporting_state,ReportingState::Malformed);assert_eq!(s.observed_bytes,100001);let mut o=observer(RetentionSelection::disabled());o.stderr_bytes(b"{\"unfinished\":");assert_eq!(o.finish(true,json!({})).reporting_state,ReportingState::Incomplete);}
#[test]fn invalid_selection_is_not_silently_disabled(){for path in ["","relative.sock"]{assert!(RetentionSelection::socket(path.into()).is_err());}}
#[test]fn unavailable_archive_does_not_stop_observation(){let mut o=observer(RetentionSelection::socket("/mrc-test-nonexistent-error.sock".into()).unwrap());let r=report();o.stderr_bytes(&r);o.stderr_bytes(&r);let s=o.finish(true,json!({"exit_code":0}));assert_eq!(s.observed_bytes,(r.len()*2)as u64);assert_eq!(s.retention_state,RetentionState::Unconfirmed);assert_eq!(s.acknowledged_bytes,0);assert!(s.terminal_summary.is_none());}
#[test]
fn interleaved_attachments_validate_offsets_hashes_and_missing_ends(){
 use sha2::{Sha256,Digest};use base64::{Engine,engine::general_purpose::STANDARD};
 fn feed(o:&mut Observation,frame:Frame){let mut bytes=protocol::codec::encode(&frame,FRAME_BYTES-1).unwrap();bytes.push(b'\n');for chunk in bytes.chunks(7){o.stderr_bytes(chunk);}}
 let context=Reporter::with_writer("fixture","1",io::sink()).context(None,None,None);
 for mode in ["valid","missing","gap","hash"] {
  let mut o=observer(RetentionSelection::disabled());let mut headers=vec![];
  for _ in 0..3 {let mut h=context.header(Level::Error,Disposition::Observation,"attempt_failed","Failure with evidence",Default::default()).unwrap();h.attachments=Some(vec![Attachment{name:"body".into(),source:"fixture".into(),media_type:"application/octet-stream".into(),representation:Representation::ObservedBytes,transformations:None}]);headers.push(h.clone());feed(&mut o,Frame::Report(h));}
  for (i,h) in headers.into_iter().enumerate(){let bytes=vec![i as u8;32768];feed(&mut o,Frame::Evidence(Evidence{protocol:ReportProtocol::Message,version:2,record:EvidenceRecord::Evidence,report_id:h.report_id.clone(),name:"body".into(),offset:if mode=="gap"{1}else{0},data_base64:STANDARD.encode(&bytes)}));
   if mode!="missing" {feed(&mut o,Frame::End(EvidenceEnd{protocol:ReportProtocol::Message,version:2,record:EndRecord::End,report_id:h.report_id,name:"body".into(),bytes_emitted:bytes.len() as u64,sha256:if mode=="hash"{"0".repeat(64)}else{format!("{:x}",Sha256::digest(bytes))},source_complete:true,ended_by:EndedBy::Eof,source_bytes_observed:Some(32768)}));}
  }
  assert_eq!(o.finish(true,json!({"exit_code":0})).reporting_state,match mode{"valid"=>ReportingState::Valid,"missing"=>ReportingState::Incomplete,_=>ReportingState::Malformed});
 }
}
