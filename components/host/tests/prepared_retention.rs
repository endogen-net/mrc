//! Actual Submit -> Host observer -> Error wire contract, with isolated process
//! environments. No deployed sockets, databases, providers or services are used.
use std::{fs,io::{BufRead,BufReader,Write},os::unix::{fs::PermissionsExt,net::UnixListener},path::{Path,PathBuf},process::Command,sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}},time::{Duration,Instant}};
use base64::{Engine,engine::general_purpose::STANDARD};
use serde_json::{Value,json};

const TRACE:&str="550e8400-e29b-41d4-a716-446655440000";
#[test]
fn deferred_selection_preserves_original_prefix_and_is_frozen_once(){
 use mrc_invocation::observation::{for_request_selected,RetentionSelection};
 let directory=tempfile::tempdir().unwrap();let socket=directory.path().join("error.sock");let archive=Archive::start(&socket,"selected");
 let expected=protocol::error_store::Expected{component:Some("mrc-submit".into()),trace_id:Some(TRACE.parse().unwrap()),request_id:None,operation:None,executable:None};
 let mut observation=for_request_selected("mrcd","test",expected.clone(),false,RetentionSelection::disabled()).await_selection();
 let prefix=b"native preparation warning\n\xff\x00\n";
 observation.stderr_bytes(prefix);
 assert!(archive.requests.lock().unwrap().is_empty());
 observation.select_retention(RetentionSelection::socket(socket).unwrap()).unwrap();
 assert!(observation.select_retention(RetentionSelection::disabled()).is_err());
 observation.stderr_bytes(b"after selection\n");
 let summary=observation.finish(true,json!({"exit_code":1}));
 assert_eq!(summary.retention_state,protocol::observation::RetentionState::Durable);
 assert_eq!(*archive.raw.lock().unwrap(),[prefix.as_slice(),b"after selection\n"].concat());
 let mut disabled=for_request_selected("mrcd","test",expected,false,RetentionSelection::disabled()).await_selection();
 disabled.stderr_bytes(prefix);disabled.select_retention(RetentionSelection::disabled()).unwrap();
 assert_eq!(disabled.finish(true,json!({"exit_code":1})).retention_state,protocol::observation::RetentionState::Disabled);
}
#[test]
fn prepared_entry_fixture(){
 let Some(directory)=std::env::var_os("MRC_TEST_PREPARED_ENTRY")else{return;};
 let directory=PathBuf::from(directory);
 let invocation=serde_json::from_slice(&fs::read(directory.join("invocation")).unwrap()).unwrap();
 let result=tokio::runtime::Runtime::new().unwrap().block_on(mrc_host::process::invoke(invocation,tokio_util::sync::CancellationToken::new()));
 fs::write(directory.join("result"),serde_json::to_vec(&result).unwrap()).unwrap();
}
struct Archive {
 stop:Arc<AtomicBool>,requests:Arc<Mutex<Vec<Value>>>,raw:Arc<Mutex<Vec<u8>>>,thread:Option<std::thread::JoinHandle<()>>,
}
impl Archive {
 fn start(socket:&Path,mode:&'static str)->Self{
  let listener=UnixListener::bind(socket).unwrap();listener.set_nonblocking(true).unwrap();
  let stop=Arc::new(AtomicBool::new(false));let requests=Arc::new(Mutex::new(Vec::new()));let raw=Arc::new(Mutex::new(Vec::new()));
  let(s,r,b)=(stop.clone(),requests.clone(),raw.clone());let socket=socket.to_owned();
  let thread=std::thread::spawn(move||{
   let deadline=Instant::now()+Duration::from_secs(30);let mut pings=0;
   while !s.load(Ordering::Acquire)&&Instant::now()<deadline{
    let(mut stream,_)=match listener.accept(){Ok(pair)=>pair,Err(e)if e.kind()==std::io::ErrorKind::WouldBlock=>{std::thread::sleep(Duration::from_millis(2));continue;},Err(e)=>panic!("accept: {e}")};
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut line=String::new();BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
    let request:Value=serde_json::from_str(&line).unwrap();r.lock().unwrap().push(request.clone());
    let input=&request["input"];
    let result=match request["operation"].as_str().unwrap(){
     "ping"=>{pings+=1;if mode=="remote"&&pings==1{fs::rename(&socket,socket.with_file_name("caller.sock")).unwrap();}json!({"ready":true})},
     "append"=>{
      assert_eq!(input["offset"].as_u64().unwrap(),b.lock().unwrap().len()as u64);
      b.lock().unwrap().extend(STANDARD.decode(input["data_base64"].as_str().unwrap()).unwrap());
      if mode=="lost_ack"{continue;}
      json!({"observation_id":input["observation_id"],"durable_through":b.lock().unwrap().len()})
     },
     "settle"=>json!({"observation_id":input["observation_id"],"durable_through":b.lock().unwrap().len()}),
     other=>panic!("unexpected archive operation: {other}"),
    };
    if mode=="unavailable"&&pings==2{fs::remove_file(&socket).unwrap();}
    writeln!(stream,"{}",json!({"protocol":"mrc-error-store","version":1,"request_id":request["request_id"],"status":"ok","result":result})).unwrap();
   }
  });
  Self{stop,requests,raw,thread:Some(thread)}
 }
}
impl Drop for Archive{fn drop(&mut self){self.stop.store(true,Ordering::Release);self.thread.take().unwrap().join().unwrap();}}
fn payload(socket:Option<&Path>)->Value{
 let mut runtime:Value=serde_json::from_str(include_str!("../../setup/examples/runtime.json")).unwrap();
 runtime["context"]=Value::Null;runtime["launch_cwd"]=Value::Null;
 runtime["run_endpoint"]=json!({"command":"/no-such-mrc-run-fixture","args":["invoke"]});
 if let Some(socket)=socket{runtime["error_socket"]=json!(socket);}
 json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"run","result_delivery":"targets","output_targets":[],
  "input":{"selection":{"type":"standalone"},"runtime":{"type":"snapshot","definition":runtime},"prompt":"test","overrides":{"account":"test"}},
  "config":{"setup_endpoint":{"command":"/bin/false","args":[]},"auth_endpoint":{"command":"/bin/false","args":[]},"consolidate_endpoint":{"command":"/bin/false","args":[]}}})
}
fn terminal(component:&str,uncertain:bool)->protocol::report::Report{
 let context=mrc_reporting::Reporter::new(component,"test").context(Some(TRACE.parse().unwrap()),None,Some("run".into()));
 let mut report=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,"fixture_failed","Fixture failure",Default::default()).unwrap();
 report.outcome=Some(protocol::message::ErrorOutcome::Failed);
 report.settlement=uncertain.then_some(protocol::message::Settlement::Uncertain);
 protocol::validation::Validate::validate(&report).unwrap();report
}
#[test]
fn scoped_terminals_ignore_nested_reports_but_do_not_allow_uncertainty_erasure(){
 use mrc_invocation::observation::{for_request_selected,RetentionSelection};
 for erase in [false,true]{
  let expected=protocol::error_store::Expected{component:None,trace_id:Some(TRACE.parse().unwrap()),request_id:None,operation:None,executable:None};
  let mut observation=for_request_selected("mrcd","test",expected,false,RetentionSelection::disabled());
  observation.scope_terminals("mrc-submit".into(),Some("mrc-run".into()));
  let original=terminal("mrc-run",true);
  let mut delivery=original.clone();delivery.report_id=mrc_reporting::fresh_id();delivery.outcome=Some(protocol::message::ErrorOutcome::DeliveryFailed);delivery.causes=Some(vec![original.report_id.clone()]);
  if erase{delivery.settlement=None;}
  for report in [original,delivery,terminal("mrc-execute",true)]{
   let mut line=serde_json::to_vec(&report).unwrap();line.push(b'\n');observation.stderr_bytes(&line);
  }
  let summary=observation.finish(true,json!({"exit_code":3}));
  assert_eq!(summary.terminal_summary.as_ref().unwrap().component,"mrc-run");
  if erase{assert!(summary.terminal_for("mrc-run",TRACE.parse().unwrap(),None,Some(3)).is_err());}
  else{assert!(summary.terminal_for("mrc-run",TRACE.parse().unwrap(),None,Some(3)).unwrap().unwrap().settlement.is_some());}
 }
}
fn invoke(directory:&Path,submit:&Path,payload:Value,remote:bool)->Value{
 let ssh=if remote{
  let launcher=directory.join("ssh");fs::write(&launcher,"#!/bin/sh\nfor arg do remote=$arg; done\nexec /bin/sh -c \"$remote\"\n").unwrap();
  fs::set_permissions(&launcher,fs::Permissions::from_mode(0o700)).unwrap();
  Some(protocol::interfaces::ssh::Connection{ssh_binary:launcher,destination:"fixture".into(),config_file:"/dev/null".into()})
 }else{None};
 let invocation=protocol::interfaces::host::Invocation{reporting_component:Some("mrc-submit".into()),retention:protocol::interfaces::invocation::Retention::Prepared,
  endpoint:protocol::interfaces::invocation::Endpoint{client:None,command:submit.into(),args:vec!["invoke".into()],ssh,discovery:None},cwd:None,payload};
 fs::write(directory.join("invocation"),serde_json::to_vec(&invocation).unwrap()).unwrap();
 let output=Command::new(std::env::current_exe().unwrap()).args(["--exact","prepared_entry_fixture","--nocapture"])
  .env("MRC_TEST_PREPARED_ENTRY",directory).env("XDG_STATE_HOME",directory.join("state"))
  .env("MRC_ERROR_SOCKET","/wrong-host-environment/error.sock").env_remove("MRC_ERROR_UPSTREAM").output().unwrap();
 assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 fs::write(directory.join("stderr"),&output.stderr).unwrap();
 serde_json::from_slice(&fs::read(directory.join("result")).unwrap()).unwrap()
}
fn emergency_bytes(directory:&Path)->Vec<u8>{
 let paths:Vec<_>=fs::read_dir(directory.join("state/mrc/emergency")).unwrap().map(|p|p.unwrap().path()).filter(|p|fs::read_to_string(p).unwrap().lines().next().is_some_and(|l|serde_json::from_str::<Value>(l).unwrap()["component"]=="mrcd")).collect();assert_eq!(paths.len(),1);
 let text=fs::read_to_string(&paths[0]).unwrap();let records:Vec<Value>=text.lines().map(|l|serde_json::from_str(l).unwrap()).collect();
 assert_eq!(records[0]["component"],"mrcd");assert_eq!(records[0]["code"],"error_path_failed");
 let mut raw=Vec::new();for r in records.iter().filter(|r|r["code"]=="error_evidence_chunk"){raw.extend(STANDARD.decode(r["facts"]["data_base64"].as_str().unwrap()).unwrap());}raw
}
#[test]
#[ignore="requires MRC_TEST_SUBMIT naming a freshly built Submit executable"]
fn actual_submit_selection_disable_archive_loss_and_remote_mapping(){
 let submit=PathBuf::from(std::env::var_os("MRC_TEST_SUBMIT").expect("explicit fresh Submit"));assert!(submit.is_absolute());
 for mode in ["selected","disabled","lost_ack","unavailable","preparation_failed","remote","remote_missing_mapping","direct"]{
  let directory=tempfile::tempdir().unwrap();let socket=directory.path().join("error.sock");
  let archive=Archive::start(&socket,mode);
  let mut request=payload(if mode=="disabled"{None}else{Some(&socket)});
  if mode=="preparation_failed"{request["input"]["overrides"]["account"]=Value::Null;request["input"]["runtime"] =json!({"type":"profile","directory":directory.path(),"name":"missing"});}
  if mode=="remote"{request["input"]["runtime"]["definition"]["caller_error_socket"]=json!(directory.path().join("caller.sock"));}
  if mode=="direct"{
   use std::process::Stdio;
   let mut process=Command::new(&submit).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
    .env("XDG_STATE_HOME",directory.path().join("state")).env_remove("MRC_ERROR_UPSTREAM").spawn().unwrap();
   let mut bytes=serde_json::to_vec(&request).unwrap();bytes.push(b'\n');process.stdin.take().unwrap().write_all(&bytes).unwrap();
   let output=process.wait_with_output().unwrap();assert_eq!(output.status.code(),Some(1));assert!(output.stdout.is_empty());
   let records:Vec<Value>=String::from_utf8(output.stderr).unwrap().lines().map(|l|serde_json::from_str(l).unwrap()).collect();
   assert!(records.iter().any(|r|r["component"]=="mrc-submit"&&r["code"]=="endpoint_spawn_failed"));
   let requests=archive.requests.lock().unwrap();assert_eq!(requests.len(),1);assert_eq!(requests[0]["operation"],"ping");
   assert!(!directory.path().join("state/mrc/emergency").exists());continue;
  }
  let result=invoke(directory.path(),&submit,request,matches!(mode,"remote"|"remote_missing_mapping"));
  let requests=archive.requests.lock().unwrap().clone();let raw=archive.raw.lock().unwrap().clone();
  assert_eq!(result["exit_code"],1,"{mode}: {result}");
  match mode{
   "selected"|"remote"=>{
    assert!(result["code"].is_null(),"{mode}: {result}");
    assert_eq!(requests.iter().filter(|r|r["operation"]=="ping").count(),2);
    assert_eq!(requests.last().unwrap()["operation"],"settle");
    let reports:Vec<Value>=String::from_utf8(raw).unwrap().lines().map(|l|serde_json::from_str(l).unwrap()).collect();
    assert!(reports.iter().any(|r|r["component"]=="mrc-submit"&&r["code"]=="endpoint_spawn_failed"),"{reports:?}");
    assert!(requests.iter().filter(|r|r["operation"]=="append").all(|r|r["input"]["descriptor"]["observer"]["component"]=="mrcd"));
    assert!(!directory.path().join("state/mrc/emergency").exists());
   },
   "disabled"=>{assert!(requests.is_empty());assert!(result["code"].is_null());assert!(!directory.path().join("state/mrc/emergency").exists());},
   "lost_ack"|"unavailable"=>{
    assert_eq!(result["code"],"dependency_error");assert_eq!(result["uncertain"],true);
    let evidence=emergency_bytes(directory.path());assert!(String::from_utf8_lossy(&evidence).contains("endpoint_spawn_failed"));
    if mode=="lost_ack"{assert_eq!(requests.iter().filter(|r|r["operation"]=="append").count(),1);assert_eq!(evidence,raw);}
   },
   "preparation_failed"=>{assert_eq!(result["code"],"dependency_error");assert!(requests.is_empty());assert!(!emergency_bytes(directory.path()).is_empty());},
   "remote_missing_mapping"=>{
    assert_eq!(result["code"],"dependency_error");assert_eq!(requests.len(),1);assert_eq!(requests[0]["operation"],"ping");
    assert!(String::from_utf8_lossy(&emergency_bytes(directory.path())).contains("caller_error_socket"));
   },
   _=>unreachable!(),
  }
 }
}

#[test]
#[ignore="requires MRC_TEST_SUBMIT naming a freshly built Submit executable"]
fn actual_submit_replacement_preserves_owner_settlement_and_transport_loss(){
 let submit=PathBuf::from(std::env::var_os("MRC_TEST_SUBMIT").expect("explicit fresh Submit"));assert!(submit.is_absolute());
 for mode in ["unknown","known","nested_after","wrong_trace","wrong_request","missing","remote_lost","remote_known"]{
  let directory=tempfile::tempdir().unwrap();let socket=directory.path().join("error.sock");
  let archive=Archive::start(&socket,"selected");
  let mut report=terminal("mrc-run",mode=="unknown");
  if mode=="wrong_trace"{report.trace_id=Some("550e8400-e29b-41d4-a716-446655440001".parse().unwrap());}
  if mode=="wrong_request"{report.request_id=Some("another-request".into());}
  let mut reports=if mode=="missing"||mode=="remote_lost"{Vec::new()}else{vec![report]};
  if mode=="nested_after"{reports.push(terminal("mrc-execute",true));}
  let lines=reports.iter().map(|r|format!("{}\n",serde_json::to_string(r).unwrap())).collect::<String>();
  let run=directory.path().join("run-fixture");let exit=if mode=="remote_lost"{255}else{1};
  fs::write(&run,format!("#!/usr/bin/python3\nimport json,sys\njson.load(sys.stdin)\nsys.stderr.write({})\nsys.stderr.flush()\nsys.exit({exit})\n",serde_json::to_string(&lines).unwrap())).unwrap();
  fs::set_permissions(&run,fs::Permissions::from_mode(0o700)).unwrap();
  let mut request=payload(Some(&socket));
  request["input"]["runtime"]["definition"]["run_endpoint"]=json!({"command":run,"args":[]});
  if mode.starts_with("remote_"){
   let ssh=directory.path().join("ssh-fixture");
   fs::write(&ssh,"#!/bin/sh\nfor arg do remote=$arg; done\nexec /bin/sh -c \"$remote\"\n").unwrap();fs::set_permissions(&ssh,fs::Permissions::from_mode(0o700)).unwrap();
   request["input"]["runtime"]["definition"]["run_endpoint"]["ssh"]=json!({"ssh_binary":ssh,"destination":"fixture","config_file":"/dev/null"});
  }
  // Submit is local even in remote cases. It really execs its replacement;
  // only the SSH transport and terminal producer are fixtures.
  let result=invoke(directory.path(),&submit,request,false);
  let unknown=matches!(mode,"unknown"|"wrong_trace"|"wrong_request"|"missing"|"remote_lost");
  assert_eq!(result["exit_code"],exit,"{mode}: {result}");assert_eq!(result["uncertain"],unknown,"{mode}: {result}");
  let requests=archive.requests.lock().unwrap();
  assert_eq!(requests.last().unwrap()["operation"],"settle","{mode}: {requests:?}");
  let settle=requests.last().unwrap();assert_eq!(settle["input"]["process"]["uncertain"],unknown,"{mode}: {settle}");
  if mode=="unknown"{assert!(String::from_utf8_lossy(&archive.raw.lock().unwrap()).contains("\"settlement\":\"uncertain\""));}
  // Evidence retention must not be mistaken for execution settlement.
  assert!(!directory.path().join("state/mrc/emergency").exists(),"{mode}");
 }
}
