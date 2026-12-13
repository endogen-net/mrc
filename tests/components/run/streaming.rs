//! Public executable streaming composition, with synthetic provider text.
use protocol::codec;
use mrc_wire_session::run::{StreamData,StreamFrame};
use serde_json::{Value,json};
use std::{fs,io::{BufRead,BufReader,Read,Write},process::{Child,Command,Stdio},sync::mpsc,time::Duration};
use tempfile::TempDir;
mod support;
const TRACE:&str="12345678-1234-4234-8234-123456789abc";
const PROVIDER:&str=r#"
import json,sys,time,os
r=json.loads(sys.stdin.buffer.readline()); mode=sys.argv[1]; directory=sys.argv[2]
stream=r['config'].get('output_mode','single')=='stream'
if mode=='schema':
 with open(directory+'/schema-request','w') as f:f.write(json.dumps(r))
assert r['config']['credentials']['access_token']=='transient-secret'
if mode in ('single','refusal'): assert not stream
else: assert stream
base=dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'])
seq=0
def delta(channel,text):
 global seq
 seq+=1
 frame=dict(base,result=dict(type='text_delta',sequence=seq,timestamp_ms=1,delta=dict(channel=channel,output_index=0,part_index=0,text=text)))
 if mode=='sequence': frame['result']['sequence']=2
 if mode=='trace': frame['trace_id']='87654321-4321-4321-8321-cba987654321'
 if mode=='request_id': frame['request_id']='wrong-turn'
 raw=(json.dumps(frame,ensure_ascii=False)+'\n').encode()
 for i in range(0,len(raw),3): sys.stdout.buffer.write(raw[i:i+3]);sys.stdout.buffer.flush()
if stream:
 delta('reasoning_summary','DISPLAY-ONLY-REASONING')
 delta('answer','Draft 界')
if mode=='wait':
 deadline=time.monotonic()+5
 while not os.path.exists(directory+'/release') and time.monotonic()<deadline: time.sleep(.01)
if mode=='cancel': time.sleep(30)
if mode in ('missing','sequence','trace','request_id'): sys.exit(0)
if mode=='failure':
 print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',timestamp_ms=1,trace_id=r['trace_id'],component='mrc-turn',request_id=r['request_id'],level='error',outcome='failed',code='provider_response_failed',message='Synthetic provider failure')),file=sys.stderr)
 print(json.dumps(dict(base,result=dict(result_complete=False))))
 sys.exit(1)
calls=[];text='Final answer'
if mode=='tools' and not any(e['type']=='tool_result' for e in r['input']['context']):
 calls=[dict(id='one',name='exec',arguments=dict(command='printf tool',cwd=directory,timeout_seconds=5,max_output_bytes=1024))];text=''
if mode=='window':
 n=sum(e['type']=='tool_result' for e in r['input']['context'])
 if n<4:
  calls=[dict(id='window-'+str(n),name='exec',arguments=dict(command='python3 -c \'print("x"*10000)\'',cwd=directory,timeout_seconds=5,max_output_bytes=32768))];text=''
if mode in ('tools','window'):
 with open(directory+'/requests','a') as f:f.write(json.dumps(r)+'\n')
final=dict(base,result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation={'provider':'fixture','output':[]})))
if mode=='refusal':
 text='I cannot complete that request.'
 final['result']['turn']=dict(text=text,calls=[],continuation=dict(version=1,provider='openai_responses',output=[
  dict(type='message',role='assistant',status='completed',content=[dict(type='refusal',refusal=text)])]))
if mode=='large': final['result']['provider_events']=[{'data':'BULK-EVIDENCE-'+('x'*(9*1024*1024))}]
raw=json.dumps(final)+'\n'
if mode=='unterminated':raw=raw.rstrip('\n')
sys.stdout.write(raw);sys.stdout.flush()
if mode=='after_final': delta('answer','Invalid late delta')
"#;
struct Fixture {dir:TempDir,request:Value}
impl Fixture {
 fn new(mode:&str)->Self {
  let dir=tempfile::tempdir().unwrap();let path=dir.path().join("turn.py");fs::write(&path,PROVIDER).unwrap();
  let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"run-stream-test","operation":"run",
   "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"Test"}}]},
   "config":{"include_evidence":true,"output_mode":"stream","credentials":{"type":"snapshot","access_token":"transient-secret","expires_at":9999999999u64},
    "settings":{"model":"synthetic","instructions":"","reasoning_effort":"low","reasoning_summary":"detailed","reasoning_context":"current_turn"},
    "turn_endpoint":{"command":"/usr/bin/python3","args":[path,mode,dir.path()]},
    "execute_endpoint":{"command":"/no-execute","args":[]},"max_turns":3}});
  if mode=="single" {request["config"].as_object_mut().unwrap().remove("output_mode");}
  if mode=="tools" || mode=="window" {
   let root=support::root();
   request["config"]["execute_endpoint"]=json!({"command":support::binary("execute/target/debug/mrc-execute"),"args":["invoke"]});
   request["config"]["tool_binaries"]=json!([support::binary("tools/exec/target/debug/mrc-tool-exec")]);
  }
  if mode=="window" {
   request["config"]["tool_binaries"].as_array_mut().unwrap().push(json!(support::binary("tools/artifact/target/debug/mrc-tool-artifact")));
   request["config"]["runtime"]=json!({"gate_sockets":{"artifact":dir.path().join("unused-gate.sock")}});
   request["config"]["tool_result_bytes"]=json!(1);
   request["config"]["max_turns"]=json!(5);
   request["config"]["artifact"]=json!({"binary":support::binary("artifact/target/debug/mrc-artifact"),"store_root":dir.path().join("artifacts")});
  }
  Self {dir,request}
 }
 fn start(&self)->Child {
  let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-run")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
  writeln!(child.stdin.take().unwrap(),"{}",self.request).unwrap();child
 }
}
fn frames(bytes:&[u8])->Vec<StreamFrame> {
 bytes.split(|b|*b==b'\n').filter(|l|!l.is_empty()).map(|l|{
  let frame:StreamFrame=codec::decode(l,34*1024*1024).unwrap();
  assert_eq!(frame.trace_id.to_string(),TRACE);assert_eq!(frame.request_id.as_deref(),Some("run-stream-test"));frame
 }).collect()
}
fn last_result(frames:&[StreamFrame])->&mrc_wire_session::run::ResultData {
 let StreamData::Final(mrc_wire_session::run::ResponseResult::Complete(result))=&frames.last().unwrap().result else {panic!("final product")};result
}
#[test]
fn deltas_arrive_before_final_and_are_not_retained_as_history() {
 let fixture=Fixture::new("wait");let mut child=fixture.start();let stdout=child.stdout.take().unwrap();let (send,recv)=mpsc::channel();
 let reader=std::thread::spawn(move ||{let mut reader=BufReader::new(stdout);let mut bytes=Vec::new();reader.read_until(b'\n',&mut bytes).unwrap();send.send(bytes.clone()).unwrap();reader.read_to_end(&mut bytes).unwrap();bytes});
 let first=recv.recv_timeout(Duration::from_secs(5)).expect("text before terminal product");assert!(matches!(frames(&first)[0].result,StreamData::Delta(_)));assert!(child.try_wait().unwrap().is_none());
 fs::write(fixture.dir.path().join("release"),"").unwrap();let output=child.wait_with_output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));assert!(output.stderr.is_empty());
 let bytes=reader.join().unwrap();let frames=frames(&bytes);assert_eq!(frames.len(),3);
 for (index,frame) in frames[..2].iter().enumerate() {let StreamData::Delta(data)=&frame.result else {panic!("delta")};assert_eq!(data.turn,1);assert_eq!(data.sequence,index as u64+1);assert!(data.timestamp_ms>0);}
 let result=last_result(&frames);assert!(result.result_complete);assert_eq!(result.texts,["Final answer"]);
 assert!(result.evidence.as_ref().unwrap().model_responses[0]["stdout_bytes"].as_u64().unwrap()>result.evidence.as_ref().unwrap().model_responses[0]["stdout_retained_bytes"].as_u64().unwrap());
 let retained=serde_json::to_string(result).unwrap();assert!(!retained.contains("DISPLAY-ONLY-REASONING"));assert!(!retained.contains("Draft"));assert!(!String::from_utf8_lossy(&bytes).contains("transient-secret"));
}
#[test]
fn omitted_mode_preserves_the_single_terminal_product() {
 let output=Fixture::new("single").start().wait_with_output().unwrap();assert!(output.status.success());assert!(output.stderr.is_empty());
 let product:mrc_wire_session::run::Product=codec::decode(&output.stdout,34*1024*1024).unwrap();assert!(matches!(product.result,mrc_wire_session::run::ResponseResult::Complete(_)));assert_eq!(frames(&output.stdout).len(),1);
}
#[test]
fn sequential_tool_turns_get_distinct_turns_and_run_wide_sequences() {
 let fixture=Fixture::new("tools");let output=fixture.start().wait_with_output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let frames=frames(&output.stdout);assert_eq!(frames.len(),5);let result=last_result(&frames);assert!(result.result_complete);assert_eq!(result.turns,2);assert_eq!(result.tool_calls_completed,1);
 for (index,frame) in frames[..4].iter().enumerate(){let StreamData::Delta(data)=&frame.result else {panic!("delta")};assert_eq!(data.sequence,index as u64+1);assert_eq!(data.turn,index/2+1);assert_eq!(data.run_id,result.run_id);}
 let requests=fs::read_to_string(fixture.dir.path().join("requests")).unwrap();assert!(!requests.contains("DISPLAY-ONLY-REASONING"));assert!(!requests.contains("Draft"));assert_eq!(requests.lines().count(),2);
}
#[test]
fn malformed_or_unfinished_streams_never_establish_completion() {
 for mode in ["sequence","trace","request_id","missing","unterminated","after_final","failure"] {
  let output=Fixture::new(mode).start().wait_with_output().unwrap();assert_eq!(output.status.code(),Some(1),"{mode}: {}",String::from_utf8_lossy(&output.stderr));
  let frames=frames(&output.stdout);let result=last_result(&frames);assert!(!result.result_complete,"{mode}");assert_eq!(result.tool_calls_completed,0);assert!(result.texts.is_empty());
  assert!(!serde_json::to_string(result).unwrap().contains("DISPLAY-ONLY-REASONING"));
 }
}
#[test]
fn cancellation_keeps_provisional_text_incomplete() {
 let fixture=Fixture::new("cancel");let mut child=fixture.start();let stdout=child.stdout.take().unwrap();let (send,recv)=mpsc::channel();
 let reader=std::thread::spawn(move ||{let mut reader=BufReader::new(stdout);let mut bytes=Vec::new();reader.read_until(b'\n',&mut bytes).unwrap();send.send(()).unwrap();reader.read_to_end(&mut bytes).unwrap();bytes});
 recv.recv_timeout(Duration::from_secs(5)).unwrap();nix::sys::signal::kill(nix::unistd::Pid::from_raw(child.id() as i32),nix::sys::signal::Signal::SIGTERM).unwrap();
 let output=child.wait_with_output().unwrap();assert_eq!(output.status.code(),Some(1));let frames=frames(&reader.join().unwrap());assert!(!last_result(&frames).result_complete);assert!(String::from_utf8_lossy(&output.stderr).contains("cancelled"));
}
#[test]
fn required_stream_delivery_failure_has_exit_three() {
 let fixture=Fixture::new("wait");let mut child=fixture.start();drop(child.stdout.take());
 let output=child.wait_with_output().unwrap();assert_eq!(output.status.code(),Some(3),"{}",String::from_utf8_lossy(&output.stderr));assert!(String::from_utf8_lossy(&output.stderr).contains("output_delivery_failed"));
 let records:Vec<Value>=output.stderr.split(|b|*b==b'\n').filter(|line|!line.is_empty()).map(|line|serde_json::from_slice(line).unwrap()).collect();
 let terminal=records.iter().rev().find(|record|record["disposition"]=="terminal").unwrap();assert_eq!(terminal["code"],"output_delivery_failed");assert_eq!(terminal["outcome"],"delivery_failed");
 assert!(records.iter().any(|r|r["facts"]["native"]["message"].is_string()));
}

#[test]
fn built_turn_provider_stream_reaches_run_before_provider_completion() {
 let fixture=Fixture::new("wait");let turn=support::binary("turn/target/debug/mrc-turn");
 let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let url=format!("http://{}/responses",listener.local_addr().unwrap());
 let (release,gate)=mpsc::channel();
 let server=std::thread::spawn(move ||{
  let (mut socket,_)=listener.accept().unwrap();socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();let mut reader=BufReader::new(socket.try_clone().unwrap());let mut length=0;
  loop {let mut line=String::new();reader.read_line(&mut line).unwrap();if line=="\r\n" {break;}if let Some((key,value))=line.split_once(':') && key.eq_ignore_ascii_case("content-length") {length=value.trim().parse().unwrap();}}
  let mut request=vec![0;length];reader.read_exact(&mut request).unwrap();let request:Value=serde_json::from_slice(&request).unwrap();
  let events=[json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"PUBLIC-ONLY"}),
   json!({"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":"Hello 界"}),
   json!({"type":"response.completed","response":{"status":"completed","output":[{"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Hello 界"}]}]}})]
   .into_iter().map(|event|format!("data: {event}\n\n")).collect::<Vec<_>>();let size:usize=events.iter().map(String::len).sum();
  write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n").unwrap();
  for (n,event) in events.iter().enumerate(){if n==2 {gate.recv_timeout(Duration::from_secs(5)).unwrap();}for chunk in event.as_bytes().chunks(3){socket.write_all(chunk).unwrap();}socket.flush().unwrap();}request
 });
 // The fixture adds an explicit synthetic response endpoint through Turn's public
 // protocol; stdout remains inherited, not buffered by this adapter.
 let wrapper=fixture.dir.path().join("built-turn.py");fs::write(&wrapper,r#"
import json,subprocess,sys
r=json.loads(sys.stdin.buffer.readline());r['config']['response_url']=sys.argv[2]
p=subprocess.run([sys.argv[1],'invoke'],input=(json.dumps(r)+'\n').encode())
sys.exit(p.returncode)
"#).unwrap();
 let mut fixture=fixture;fixture.request["config"]["turn_endpoint"]=json!({"command":"/usr/bin/python3","args":[wrapper,turn,url]});
 let mut child=fixture.start();let stdout=child.stdout.take().unwrap();let (send,recv)=mpsc::channel();
 let reader=std::thread::spawn(move ||{let mut reader=BufReader::new(stdout);let mut bytes=Vec::new();reader.read_until(b'\n',&mut bytes).unwrap();send.send(bytes.clone()).unwrap();reader.read_to_end(&mut bytes).unwrap();bytes});
 let first=recv.recv_timeout(Duration::from_secs(5)).expect("built Turn streams before provider completion");assert!(matches!(frames(&first)[0].result,StreamData::Delta(_)));assert!(child.try_wait().unwrap().is_none());release.send(()).unwrap();
 let output=child.wait_with_output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));let frames=frames(&reader.join().unwrap());assert_eq!(frames.len(),3);let result=last_result(&frames);assert_eq!(result.texts,["Hello 界"]);
 // Live reasoning is provisional output, not duplicated terminal evidence.
 assert!(!serde_json::to_string(&result.evidence.as_ref().unwrap().history).unwrap().contains("PUBLIC-ONLY"));
 assert!(!serde_json::to_string(&result.evidence.as_ref().unwrap().interaction_items).unwrap().contains("PUBLIC-ONLY"));
 assert!(result.evidence.as_ref().unwrap().model_responses[0]["product"]["result"]["provider_events"].as_array().is_none_or(Vec::is_empty));
 assert_eq!(server.join().unwrap()["reasoning"]["summary"],"detailed");
}

#[test]
fn full_products_retain_large_provider_evidence() {
 let fixture=Fixture::new("large");
 let output=fixture.start().wait_with_output().unwrap();assert!(output.status.success());
 assert!(output.stdout.len()>8*1024*1024);
 assert_eq!(last_result(&frames(&output.stdout)).evidence.as_ref().unwrap().model_responses[0]["product"]["result"]["provider_events"][0]["data"].as_str().unwrap().len(),9*1024*1024+14);
}
#[test]
fn operational_failure_keeps_original_dependency_references() {
 let fixture=Fixture::new("failure");
 let output=fixture.start().wait_with_output().unwrap();assert_eq!(output.status.code(),Some(1));
 let frame_list=frames(&output.stdout);let result=last_result(&frame_list);
 assert!(!result.result_complete);assert!(!result.evidence.as_ref().unwrap().history.is_empty()&&!result.evidence.as_ref().unwrap().model_responses.is_empty());
 let error:Value=serde_json::from_slice(output.stderr.split(|b|*b==b'\n').find(|l|!l.is_empty()).unwrap()).unwrap();
 let summary=&result.evidence.as_ref().unwrap().model_responses[0]["observation"];
 assert_eq!(error["causes"],json!([summary["terminal_summary"]["report_id"]]));
 assert_eq!(error["dependencies"][0],summary["observation_ref"]);
 assert!(!String::from_utf8_lossy(&output.stderr).contains("Synthetic provider failure"));
}

#[test]
fn schema_settings_pass_through_to_turn_separately_from_context() {
 let mut fixture=Fixture::new("schema");
 let format=json!({"type":"json_schema","name":"answer","strict":true,"schema":{"type":"unchecked-provider-type"}});
 fixture.request["config"]["settings"]["output_format"]=format.clone();
 let output=fixture.start().wait_with_output().unwrap();
 assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let received:Value=serde_json::from_slice(&fs::read(fixture.dir.path().join("schema-request")).unwrap()).unwrap();
 assert_eq!(received["config"]["settings"]["output_format"],format);
 assert_eq!(received["input"]["context"],fixture.request["input"]["items"]);
 assert_eq!(received["config"]["settings"]["instructions"],"");
 // Provider output is deliberately not JSON: no output-schema validation here.
 assert_eq!(last_result(&frames(&output.stdout)).texts,["Final answer"]);
}

// Capture the public output-target transport, including separate publisher connections.
fn progress_records(fixture:&mut Fixture)->(bool,Vec<protocol::output::Record>) {
 use std::sync::{Arc,atomic::{AtomicBool,Ordering}};
 use std::os::unix::net::UnixListener;
 let path=fixture.dir.path().join("progress.sock");let listener=UnixListener::bind(&path).unwrap();listener.set_nonblocking(true).unwrap();
 fixture.request["output_targets"]=json!([{"id":"progress","socket_path":path,"select":{"kinds":["lifecycle","data"],"components":["mrc-run"],"surfaces":["interaction.admitting","interaction.admitted","model.preparing","conversation.input","progress","run.stats"]}}]);
 let stop=Arc::new(AtomicBool::new(false));let stopped=stop.clone();
 let reader=std::thread::spawn(move|| {
  let mut readers=Vec::new();
  loop {
   match listener.accept() {
    Ok((socket,_))=>readers.push(std::thread::spawn(move|| {
     socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
     BufReader::new(socket).lines().map(|line|serde_json::from_str::<protocol::output::Record>(&line.unwrap()).unwrap()).collect::<Vec<_>>()
    })),
    Err(error) if error.kind()==std::io::ErrorKind::WouldBlock=>{if stopped.load(Ordering::Relaxed) {break;}std::thread::sleep(Duration::from_millis(2));},
    Err(error)=>panic!("{error}"),
   }
  }
  readers.into_iter().flat_map(|reader|reader.join().unwrap()).collect::<Vec<_>>()
 });
 let output=fixture.start().wait_with_output().unwrap();
 stop.store(true,Ordering::Relaxed);
 (output.status.success(),reader.join().unwrap())
}
#[test]
fn admitted_number_and_current_input_are_emitted_over_output_targets() {
 let mut fixture=Fixture::new("single");fixture.request["input"]["turn_number"]=json!(89);
 fixture.request["input"]["history"]=json!([{"type":"message","message":{"role":"user","content":"private earlier prompt"}}]);
 let (success,records)=progress_records(&mut fixture);assert!(success);
 let admitted:Vec<_>=records.iter().filter(|r|r.surface=="interaction.admitted").collect();assert_eq!(admitted.len(),1);assert_eq!(admitted[0].values[""]["turn_number"],89);
 let inputs:Vec<_>=records.iter().filter(|r|r.surface=="conversation.input").collect();assert_eq!(inputs.len(),1);
 assert_eq!(inputs[0].values[""],json!({"messages":[{"role":"user","content":"Test"}]}));
 assert!(records.iter().position(|r|r.surface=="interaction.admitted").unwrap()<records.iter().position(|r|r.surface=="conversation.input").unwrap());
 assert!(!serde_json::to_string(&records).unwrap().contains("private earlier prompt"));
 assert!(!serde_json::to_string(&records).unwrap().contains("transient-secret"));
}
#[test]
fn failed_admission_never_announces_a_turn_or_user_input() {
 let mut fixture=Fixture::new("single");fixture.request["input"]["turn_number"]=json!(89);
 fixture.request["config"]["recording"]=json!({"state_endpoint":{"command":"/missing-state","args":[]},"database_path":fixture.dir.path().join("state.db"),"scope":{"type":"standalone"},"timeout_seconds":5});
 let (success,records)=progress_records(&mut fixture);assert!(!success);
 assert!(records.iter().any(|r|r.surface=="interaction.admitting"));
 assert!(!records.iter().any(|r|matches!(r.surface.as_str(),"interaction.admitted"|"conversation.input"|"model.preparing")));
}
#[test]
fn tool_continuations_do_not_echo_the_initial_prompt_again() {
 let mut fixture=Fixture::new("tools");let (success,records)=progress_records(&mut fixture);assert!(success);
 assert_eq!(records.iter().filter(|r|r.surface=="conversation.input").count(),1);
 assert_eq!(records.iter().filter(|r|r.surface=="interaction.admitted").count(),1);
 assert_eq!(records.iter().filter(|r|r.surface=="model.preparing").count(),2);
 let events:Vec<_>=records.iter().filter(|r|r.surface=="progress").map(|r|r.values[""]["event_data"]["event"].as_str().unwrap()).collect();
 assert_eq!(events.iter().filter(|e|**e=="tool_started").count(),1);
 assert_eq!(events.iter().filter(|e|**e=="tool_completed").count(),1);
 let stats:Vec<_>=records.iter().filter(|r|r.surface=="run.stats").collect();
 assert_eq!(stats.len(),2);
 for record in &stats {
  let body=&record.values[""]["body"];
  let sum:u64=["tools_bytes","steering_bytes","full_results_bytes","references_bytes","calls_bytes","arguments_bytes","assistant_messages_bytes","summaries_bytes","encrypted_bytes","reasoning_fields_bytes","unavailable_bytes"]
   .iter().map(|k|body[k].as_u64().unwrap()).sum();
  assert_eq!(body["total_bytes"],sum);
 }

 let value=&stats[1].values[""];
 assert_eq!(value["tool_result_window"]["budget_bytes"],96*1024);
 assert_eq!(value["tool_result_window"]["full"]["items"],1);
 assert_eq!(value["tool_result_window"]["referenced"]["items"],0);
 assert_eq!(value["body"]["full_results_bytes"],value["tool_result_window"]["full"]["bytes"]);
 assert!(value["body"]["total_bytes"].as_u64().unwrap()>value["body"]["full_results_bytes"].as_u64().unwrap());
 assert_eq!(events.iter().filter(|e|**e=="tools_discovering").count(),2);
}

#[test]
fn recent_result_window_projects_only_model_input_and_keeps_complete_evidence() {
 let fixture=Fixture::new("window");
 let output=fixture.start().wait_with_output().unwrap();
 assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let frames=frames(&output.stdout);let result=last_result(&frames);
 assert!(result.result_complete);assert_eq!(result.turns,5);assert_eq!(result.tool_calls_completed,4);
 let requests:Vec<Value>=fs::read_to_string(fixture.dir.path().join("requests")).unwrap().lines().map(|l|serde_json::from_str(l).unwrap()).collect();
 assert_eq!(requests.len(),5);
 for (invocation,request) in requests.iter().enumerate().skip(1) {
  let results:Vec<_>=request["input"]["context"].as_array().unwrap().iter().filter(|e|e["type"]=="tool_result").collect();
  for (n,entry) in results.iter().enumerate() {
   assert_eq!(entry["id"],format!("window-{n}"));
   if n+1<invocation {
    assert_eq!(entry["output"]["output_omitted"],true);
    let args=&entry["output"]["reference"]["retrieve_response"];
    let path=std::path::Path::new(args["store_root"].as_str().unwrap()).join(args["artifact_id"].as_str().unwrap()).join("content").join(args["relative_path"].as_str().unwrap());
    let retained:Value=serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(serde_json::to_vec(&retained["result"]).unwrap().len()>8192);
   } else {
    assert!(serde_json::to_vec(&entry["output"]["output"]).unwrap().len()>8192);
    assert_eq!(entry["output"]["output"]["command_success"],true);
    assert!(entry["output"]["output_omitted"].is_null());
   }
  }
 }
 let evidence=result.evidence.as_ref().unwrap();
 let full:Vec<_>=evidence.history.iter().filter_map(|e|match e {
  mrc_wire_provider::turn::Entry::ToolResult {output,..}=>Some(output),_=>None,
 }).collect();
 assert_eq!(full.len(),4);
 assert!(full.iter().all(|output|output["output_omitted"].is_null() && serde_json::to_vec(&output["output"]).unwrap().len()>8192));
}
#[test]
fn effective_format_is_retained_in_final_product_for_late_subscribers(){
 for format in [json!({"type":"text"}),json!({"type":"json_schema","name":"verdict","strict":false,"schema":{"type":"object","properties":{"success":{"type":"boolean"},"reason":{"type":"string"}}}})] {
  let mut f=Fixture::new("single");f.request["config"]["settings"]["output_format"]=format.clone();
  let output=f.start().wait_with_output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
  let product:Value=serde_json::from_slice(&output.stdout).unwrap();
  assert_eq!(product["result"]["output_format"],format);
 }
}

#[test]
fn explicit_refusal_selects_plain_text_for_a_structured_request() {
    let mut fixture=Fixture::new("refusal");
    fixture.request["config"].as_object_mut().unwrap().remove("output_mode");
    fixture.request["config"]["settings"]["output_format"]=json!({"type":"json_schema","name":"answer",
        "strict":false,"schema":{"type":"object"}});
    let output=fixture.start().wait_with_output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    let response:Value=serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["result"]["refusal"],true);
    assert_eq!(response["result"]["output_format"]["type"],"text");
    assert_eq!(response["result"]["texts"],json!(["I cannot complete that request."]));
}
