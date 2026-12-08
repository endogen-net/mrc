//! Process-to-storage integration. Socket transport is covered separately by
//! tests/error_chain.py; this fixture does not stand in for that socket test.
use std::{io::Write,process::{Command,Stdio}};
use serde_json::{json,Value};
use base64::{Engine,engine::general_purpose::STANDARD};
use mrc_error::store::Store;
use protocol::{error_store::*,report::Frame};
fn query(store:&mut Store,operation:&str,input:Value)->Value {
 store.execute(&Request::new(mrc_reporting::fresh_id(),operation,input).unwrap()).unwrap()
}
#[test]
#[ignore="requires MRC_TEST_QUEUE_BIN pointing to a freshly built Queue executable"]
fn real_queue_native_evidence_survives_durable_reopen_and_public_range_queries(){
 let binary=std::env::var_os("MRC_TEST_QUEUE_BIN").expect("freshly built Queue binary");
 let directory=std::env::temp_dir().join(format!("mrc-native-archive-{}",mrc_reporting::fresh_id()));
 let absent=directory.join("not-created/queue.db");
 let trace="12345678-1234-4234-8234-123456789abc";let id=mrc_reporting::fresh_id();
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":trace,"request_id":id,"operation":"read","input":{"goal":"g","limit":1},"config":{"database_path":absent}});
 let mut child=Command::new(&binary).arg("invoke").env_remove("MRC_ERROR_SOCKET").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
 writeln!(child.stdin.take().unwrap(),"{request}").unwrap();let output=child.wait_with_output().unwrap();
 assert_eq!(output.status.code(),Some(1));assert!(output.stdout.is_empty());
 let Frame::Report(header)=protocol::codec::decode::<Frame>(output.stderr.split(|b|*b==b'\n').next().unwrap(),65535).unwrap()else{panic!("Queue report")};
 let observer=mrc_reporting::Reporter::with_writer("fixture-supervisor","1",std::io::sink());
 let descriptor=Descriptor{observer:Emitter{component:"fixture-supervisor".into(),instance_id:mrc_reporting::instance_id().into()},boundary_kind:BoundaryKind::MrcProcess,expected:Expected{component:Some("mrc-queue".into()),trace_id:Some(trace.parse().unwrap()),request_id:Some(id),operation:Some("read".into()),executable:Some(binary.to_string_lossy().into())},source_exclusions:vec![]};
 let mut observation=mrc_invocation::observation::Observation::begin(descriptor.clone(),mrc_invocation::observation::RetentionSelection::disabled(),observer.context(Some(trace.parse().unwrap()),None,None));
 let reference=observation.reference();
 {
  let mut store=Store::open(&directory,None).unwrap();
  let mut offset=0;
  for bytes in output.stderr.chunks(31){
   observation.stderr_bytes(bytes);
   let mut input=json!({"observation_id":reference.observation_id,"offset":offset,"data_base64":STANDARD.encode(bytes)});
   if offset==0{input["descriptor"]=serde_json::to_value(&descriptor).unwrap();}
   let ack=query(&mut store,"append",input);offset+=bytes.len();assert_eq!(ack["durable_through"],offset);
  }
  let summary=observation.finish(true,json!({"exit_code":1}));assert_eq!(summary.terminal_summary.unwrap().report_id,header.report_id);
  query(&mut store,"settle",json!({"observation_id":reference.observation_id,"observed_bytes":output.stderr.len(),"eof":true,"process":{"exit_code":1}}));
 }
 {
  let mut store=Store::open(&directory,None).unwrap();
  let page=query(&mut store,"list",json!({"trace_id":trace}));assert_eq!(page["reports"][0]["report_id"],header.report_id);
  let retained=query(&mut store,"get",json!({"report_id":header.report_id}));
  assert_eq!(retained["header"]["facts"]["database_path"],json!(absent));
  assert_eq!(retained["header"]["facts"]["native"]["primary_code"],14);
  assert_eq!(retained["storage"]["settlement"]["process"]["exit_code"],1);
  let mut bytes=vec![];let mut offset=0;
  loop{let part=query(&mut store,"read_raw",json!({"observation_id":reference.observation_id,"offset":offset,"length":43}));let chunk=STANDARD.decode(part["data_base64"].as_str().unwrap()).unwrap();if chunk.is_empty(){break;}offset+=chunk.len();bytes.extend(chunk);}
  assert_eq!(bytes,output.stderr);
 }
 std::fs::remove_dir_all(directory).unwrap();
}
