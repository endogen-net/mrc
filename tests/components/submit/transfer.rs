use protocol as error_test_wire;
#[path="../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Public one-shot transfer: anonymous large stdin, frozen selection, no credential preflight.
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Stdio},time::{Duration,Instant}};
const BIN:&str=env!("CARGO_BIN_EXE_mrc-submit");
const TRACE:&str="550e8400-e29b-41d4-a716-446655440000";
fn endpoint(path:&std::path::Path)->Value {json!({"command":"/usr/bin/python3","args":[path]})}

fn inline_profile(name:&str,binary:&str)->Value {
 json!({"name":name,"definition":{"tool_binaries":[binary],"tool_config":{binary:{"root":"/project"}}}})
}
fn echo_run_config(dir:&std::path::Path){
 std::fs::write(dir.join("run.py"),"import json,sys\nr=json.loads(sys.stdin.readline());print(json.dumps(r['config']))\n").unwrap();
}
#[test]
fn goal_inline_profiles_are_read_during_preparation_and_share_request_composition(){
 let d=tempfile::tempdir().unwrap();let mut r=request(d.path());echo_run_config(d.path());
 let source=d.path().join("goal.py");std::fs::write(&source,r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline());g=json.loads(pathlib.Path(__file__).with_name('goal.json').read_text())
result=dict(goal=g) if r['operation']=='goal_get' else dict(goal_id=g['id'],entries=[])
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=result)))
"#).unwrap();
 r["input"]["selection"]=json!({"type":"goal","endpoint":endpoint(&source),"config":{"database_path":"/tmp/fixture-goals.sqlite"},"goal":{"id":"goal-id"}});
 let mut goal=json!({"id":"goal-id","revision":0,"name":"/project","instructions":"work","scope_id":"scope","runtime_ref":"default","locations":[],"account":"synthetic-account"});
 r["input"]["inline_tool_profiles"]=json!([inline_profile("caller","/executor/caller")]);
 for path in ["/executor/first","/executor/second"] {
  goal["inline_tool_profiles"]=json!([inline_profile("project",path)]);
  std::fs::write(d.path().join("goal.json"),goal.to_string()).unwrap();
  let out=spawn(&r).wait_with_output().unwrap();assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
  let config:Value=serde_json::from_slice(&out.stdout).unwrap();
  assert_eq!(config["tool_binaries"],json!([path,"/executor/caller"]));
  assert!(config.get("inline_tool_profiles").is_none());
 }
 // Equal definitions selected by the Goal and caller still conflict.
 r["input"]["inline_tool_profiles"]=goal["inline_tool_profiles"].clone();
 let out=spawn(&r).wait_with_output().unwrap();assert!(!out.status.success());assert!(out.stdout.is_empty());
 let report=error_test::terminal(&out.stderr).unwrap();assert_eq!(report["code"],"conflict");
 assert_eq!(report["facts"]["sources"],json!(["goal.inline_tool_profiles[0]","input.inline_tool_profiles[0]"]));
 // A runtime reference cannot be satisfied/overridden by an inline Goal entry.
 r["input"]["inline_tool_profiles"]=json!([]);
 r["input"]["runtime"]["definition"]["tool_directory"]=json!(d.path());
 r["input"]["runtime"]["definition"]["tool_profiles"]=json!([{"name":"project"}]);
 let out=spawn(&r).wait_with_output().unwrap();assert!(!out.status.success());assert!(out.stdout.is_empty());
 let report=error_test::terminal(&out.stderr).unwrap();assert_eq!(report["code"],"conflict");
 assert_eq!(report["facts"]["sources"],json!(["runtime.tool_profiles[0]","goal.inline_tool_profiles[0]"]));
}
#[test]
fn inline_tools_need_no_setup_files_and_reach_ordinary_execution_config(){
 for selection in [json!({"type":"standalone"}),json!({"type":"scoped","scope_id":"history"})] {
  let d=tempfile::tempdir().unwrap();let mut r=request(d.path());echo_run_config(d.path());
  r["input"]["selection"]=selection;
  r["input"]["inline_tool_profiles"]=json!([inline_profile("project-tools","/executor/project-tools")]);
  // The default request has an unusable Setup endpoint and no tool directory.
  let out=spawn(&r).wait_with_output().unwrap();assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
  let config:Value=serde_json::from_slice(&out.stdout).unwrap();
  assert_eq!(config["tool_binaries"],json!(["/executor/project-tools"]));
  assert_eq!(config["tool_config"],r["input"]["inline_tool_profiles"][0]["definition"]["tool_config"]);
  assert!(config.get("inline_tool_profiles").is_none());
 }
}
#[test]
fn referenced_and_inline_tools_share_composition_without_inline_lookup(){
 let d=tempfile::tempdir().unwrap();let mut r=request(d.path());echo_run_config(d.path());
 let setup=d.path().join("setup.py");std::fs::write(&setup,r#"import json,sys
r=json.loads(sys.stdin.readline());assert r['operation']=='tool_profile_get';assert r['input']['name']=='programming'
definition=dict(tool_binaries=['/executor/common'],tool_config={'/executor/common':dict(enabled=True)})
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=dict(name='programming',revision='a'*64,document=definition,definition=definition))))
"#).unwrap();
 r["config"]["setup_endpoint"]=endpoint(&setup);
 r["input"]["runtime"]["definition"]["tool_directory"]=json!(d.path());
 r["input"]["runtime"]["definition"]["tool_profiles"]=json!([{"name":"programming"}]);
 r["input"]["inline_tool_profiles"]=json!([inline_profile("project-tools","/executor/project-tools")]);
 let out=spawn(&r).wait_with_output().unwrap();assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
 let config:Value=serde_json::from_slice(&out.stdout).unwrap();
 assert_eq!(config["tool_binaries"],json!(["/executor/common","/executor/project-tools"]));
 assert_eq!(config["tool_config"],json!({"/executor/common":{"enabled":true},"/executor/project-tools":{"root":"/project"}}));
}
#[test]
fn inline_identity_conflicts_reject_before_saved_lookup_or_run(){
 for referenced in [false,true] {
  let d=tempfile::tempdir().unwrap();let mut r=request(d.path());
  let profile=inline_profile("programming","/executor/tool");
  r["input"]["inline_tool_profiles"]=json!([profile]);
  if referenced {
   r["input"]["runtime"]["definition"]["tool_directory"]=json!(d.path());
   r["input"]["runtime"]["definition"]["tool_profiles"]=json!([{"name":"programming"}]);
  } else {
   r["input"]["inline_tool_profiles"]=json!([profile,profile]);
  }
  let out=spawn(&r).wait_with_output().unwrap();assert!(!out.status.success());assert!(out.stdout.is_empty());
  let report=error_test::terminal(&out.stderr).unwrap();
  assert_eq!(report["code"],"conflict");
  assert_eq!(report["facts"]["reason"],"duplicate_tool_profile");
  assert_eq!(report["facts"]["profile"],"programming");
  assert_eq!(report["facts"]["sources"],if referenced{json!(["runtime.tool_profiles[0]","input.inline_tool_profiles[0]"])}else{json!(["input.inline_tool_profiles[0]","input.inline_tool_profiles[1]"])});
 }
}
#[test]
fn inline_tool_config_conflicts_keep_existing_composer_rejection(){
 let d=tempfile::tempdir().unwrap();let mut r=request(d.path());
 let a=inline_profile("one","/executor/tool");let mut b=a.clone();b["name"]=json!("two");b["definition"]["tool_config"]["/executor/tool"]["root"]=json!("/different");
 r["input"]["inline_tool_profiles"]=json!([a,b]);
 let out=spawn(&r).wait_with_output().unwrap();assert!(!out.status.success());assert!(out.stdout.is_empty());
 let report=error_test::terminal(&out.stderr).unwrap();assert_eq!(report["code"],"conflict");
 assert_eq!(report["facts"]["reason"],"tool_configuration_conflict");
 assert_eq!(report["facts"]["profiles"],json!(["one","two"]));
}
#[test]
fn malformed_inline_profiles_are_rejected_without_preparation(){
 for profile in [json!({"name":"../bad","definition":{}}),json!({"name":"bad","definition":{"tool_binaries":["relative"]}}),json!({"name":"bad","definition":{"tool_binaries":[],"surprise":true}})] {
  let d=tempfile::tempdir().unwrap();let mut r=request(d.path());r["input"]["inline_tool_profiles"]=json!([profile]);
  let out=spawn(&r).wait_with_output().unwrap();assert!(!out.status.success());assert!(out.stdout.is_empty());
  assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"],"input_invalid");
 }
}

#[test]
fn scoped_preparation_does_not_require_a_goal() {
 { let operation="run";
  let d=tempfile::tempdir().unwrap();let mut request=request(d.path());
  let context=d.path().join("context.py");
  std::fs::write(&context,r#"import json,sys
r=json.loads(sys.stdin.readline()); i=r['input']
assert i['scope_id']=='history-scope'
assert i['additional_instructions']=='Caller-owned instructions'
assert i['paths']==[dict(path='/tmp',working_directory=True)]
assert not any(k.startswith('goal') for k in i)
result=dict(instructions=i['additional_instructions'],input=[dict(type='message',message=dict(role='user',content=i['prompt']))],sources=dict(scope_id='history-scope',policies=[],history=dict(after_ordinal=0,through_ordinal=0,complete=True,interactions=[])),budget=dict(unit='serialized_utf8_bytes',limit=10000,used=1,source_bytes=0),replay=dict(format='openai_responses_v1',projection='conversation_v1',excluded_developer_messages=0,excluded_readable_reasoning=0,excluded_interactions=[]))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=result)))
"#).unwrap();
  request["input"]["selection"]=json!({"type":"scoped","scope_id":"history-scope","instructions":"Caller-owned instructions","paths":[{"path":"/tmp","working_directory":true}]});
  request["input"]["runtime"]["definition"]["context"]=json!({"history":{"mode":"full"},"endpoint":endpoint(&context),"policies":[],"config":{"state":{"endpoint":{"command":"/unused-state","args":[]},"config":{"database_path":"/unused"}},"replay_format":"openai_responses_v1","budget_bytes":10000,"max_source_bytes":10000,"history_page_size":10,"max_history_interactions":10}});
  std::fs::write(d.path().join("run.py"),"import json,sys\nprint(json.dumps(json.loads(sys.stdin.readline())))\n").unwrap();
  request["input"]["runtime"]["definition"]["recording"]=json!({"state_endpoint":{"command":"/unused-state","args":[]},"database_path":"/unused","timeout_seconds":10});
  request["operation"]=json!(operation);
  let output=spawn(&request).wait_with_output().unwrap();
  assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
  let result:Value=serde_json::from_slice(&output.stdout).unwrap();
   assert_eq!(result["config"]["recording"]["scope"]["type"],"scoped");
   assert_eq!(result["config"]["recording"]["scope"]["scope_id"],"history-scope");
   assert_eq!(result["config"]["workdir"],"/tmp");
 }
}
#[test]
fn scoped_instructions_and_paths_without_context_use_instruction_lane(){
 let d=tempfile::tempdir().unwrap();let mut request=request(d.path());
 let text="## Work\n\nPlace docs in docs/.\nUnicode: λ";
 let paths=json!([{"path":"/tmp","working_directory":true,"description":"Work directory"},{"path":"web:/srv/docs","working_directory":false}]);
 request["input"]["selection"]=json!({"type":"scoped","scope_id":"history","instructions":text,"paths":paths});
 request["input"]["runtime"]["definition"]["execution"]["settings"]["instructions"]=json!("runtime guidance");
 let output=spawn(&request).wait_with_output().unwrap();
 assert_eq!(output.status.code(),Some(7),"{}",String::from_utf8_lossy(&output.stderr));
 let result:Value=serde_json::from_slice(&output.stdout).unwrap();
 let expected=format!("runtime guidance\n\n# Goal instructions\n\n{text}\n\n# Goal locations\n\n{}",serde_json::to_string(&serde_json::from_value::<Vec<protocol::location::Location>>(paths).unwrap()).unwrap());
 assert_eq!(result["instructions"],expected);
 assert_eq!(result["history"],json!([]));
 assert_eq!(result["prompt_bytes"],5);
}

fn request(dir:&std::path::Path)->Value {
 let target=dir.join("run.py");
 std::fs::write(&target,r#"import json,sys,os
r=json.loads(sys.stdin.readline())
assert r['config']['credentials']['type']=='auth'
assert r['config']['credentials']['source']['account_id']=='synthetic-account'
assert r['config']['return_context'] is True
assert len(r['input']['items'])==1
assert r['request_id']=='transfer-test'
print(json.dumps(dict(pid=os.getpid(),trace=r['trace_id'],prompt_bytes=len(r['input']['items'][0]['message']['content']),history=r['input']['history'],model=r['config']['settings']['model'],effort=r['config']['settings']['reasoning_effort'],summary=r['config']['settings']['reasoning_summary'],output_format=r['config']['settings'].get('output_format'),instructions=r['config']['settings']['instructions'])),flush=True)
sys.exit(7)
"#).unwrap();
 let mut runtime:Value=serde_json::from_str(include_str!("../setup/fixtures/runtime.json")).unwrap();
 runtime["account"]=json!("synthetic-account");runtime["launch_cwd"]=json!(dir);runtime["context"]=Value::Null;
 runtime["run_endpoint"]=endpoint(&target);runtime["auth_endpoint"]=json!({"command":"/never-invoked-auth","args":["invoke"]});
 json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"transfer-test","operation":"run",
  "input":{"selection":{"type":"standalone"},"runtime":{"type":"snapshot","definition":runtime},"prompt":"hello"},
  "config":{"setup_endpoint":{"command":"/unused-setup","args":[]},"auth_endpoint":{"command":"/unused-auth","args":[]}}})
}
fn spawn(request:&Value)->std::process::Child {
 let state=request["input"]["runtime"]["definition"]["launch_cwd"].as_str().or_else(||request["input"]["runtime"]["directory"].as_str()).map(std::path::PathBuf::from).expect("test state directory");
 let mut child=Command::new(BIN).env("XDG_STATE_HOME",state.join("emergency-state")).env_remove("MRC_ERROR_SOCKET").arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
 writeln!(child.stdin.take().unwrap(),"{request}").unwrap();child
}
#[test]
fn large_anonymous_stdin_replaces_pid_and_preserves_actual_exit_and_correlation(){
 let d=tempfile::tempdir().unwrap();let mut request=request(d.path());request["input"]["prompt"]=json!("x".repeat(512*1024));
 request["input"]["carry_forward"]=json!({"complete":true,"history":[{"type":"message","message":{"role":"assistant","content":"previous"}}]});
 let child=spawn(&request);let pid=child.id();let output=child.wait_with_output().unwrap();assert_eq!(output.status.code(),Some(7),"{}",String::from_utf8_lossy(&output.stderr));assert!(output.stderr.is_empty());
 let result:Value=serde_json::from_slice(&output.stdout).unwrap();assert_eq!(result["pid"],pid);assert_eq!(result["trace"],TRACE);assert_eq!(result["prompt_bytes"],512*1024);assert_eq!(result["history"],request["input"]["carry_forward"]["history"]);
 assert_eq!(std::fs::read_dir(d.path()).unwrap().count(),1); // No named replacement input.
}
#[test]
fn exec_failure_is_submit_owned_and_has_no_stdout(){
 let d=tempfile::tempdir().unwrap();let mut request=request(d.path());request["input"]["runtime"]["definition"]["run_endpoint"]=json!({"command":"/missing-executable","args":[]});
 let output=spawn(&request).wait_with_output().unwrap();assert_eq!(output.status.code(),Some(1));assert!(output.stdout.is_empty());
 let record:Value=error_test::terminal(&output.stderr).unwrap();assert_eq!(record["component"],"mrc-submit");assert_eq!(record["code"],"endpoint_spawn_failed");assert_eq!(record["request_id"],"transfer-test");assert_eq!(record["facts"]["native"]["errno"],2);assert_eq!(record["facts"]["phase"],"exec");assert_eq!(record["trace_id"],TRACE);
}
#[test]
fn profile_auth_and_runtime_are_revision_pinned_before_transfer(){
 let d=tempfile::tempdir().unwrap();let mut request=request(d.path());let mut runtime=request["input"]["runtime"]["definition"].clone();
 runtime["execution"]["response_url"]=json!("http://127.0.0.1:8089/v1/responses");
 let target=d.path().join("run.py");let script=std::fs::read_to_string(&target).unwrap();
 std::fs::write(&target,script.replace("assert r['config']['credentials']['type']=='auth'","assert r['config']['response_url']=='http://127.0.0.1:8089/v1/responses'\nassert r['config']['credentials']['type']=='auth'")).unwrap();
 std::fs::write(d.path().join("runtime.json"),runtime.to_string()).unwrap();
 let setup=d.path().join("setup.py");std::fs::write(&setup,r#"import json,sys,pathlib
p=pathlib.Path(__file__).parent;r=json.loads(sys.stdin.readline());assert r['operation'] in ('profile_auth_get','profile_get')
with (p/'reads').open('a') as f:f.write('read\n')
runtime=json.loads((p/'runtime.json').read_text())
if r['operation']=='profile_auth_get':
 print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(name='personal',revision='a'*64,endpoint=runtime['auth_endpoint'],directory='/test/auth'))));sys.exit(0)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(name='personal',revision='a'*64,writable=True,document=runtime,runtime=runtime,metadata=dict(description='synthetic')))))
"#).unwrap();
 request["input"]["runtime"]=json!({"type":"profile","directory":d.path(),"name":"personal","expected_revision":"b".repeat(64)});request["input"]["overrides"]=json!({"account":"synthetic-account"});request["config"]["setup_endpoint"]=endpoint(&setup);
 let rejected=spawn(&request).wait_with_output().unwrap();assert_eq!(rejected.status.code(),Some(1));assert!(rejected.stdout.is_empty());let error:Value=error_test::terminal(&rejected.stderr).unwrap();assert_eq!(error["code"],"conflict");
 request["input"]["runtime"]["expected_revision"]=json!("a".repeat(64));let accepted=spawn(&request).wait_with_output().unwrap();assert_eq!(accepted.status.code(),Some(7),"{}",String::from_utf8_lossy(&accepted.stderr));assert_eq!(std::fs::read_to_string(d.path().join("reads")).unwrap(),"read\nread\nread\n");
}
#[test]
fn cancellation_during_preparation_reaps_the_owned_child(){
 let d=tempfile::tempdir().unwrap();let mut request=request(d.path());let setup=d.path().join("waiting.py");
 std::fs::write(&setup,r#"import sys,os,time,pathlib
sys.stdin.readline();pathlib.Path(__file__).with_suffix('.pid').write_text(str(os.getpid()));time.sleep(60)
"#).unwrap();
 request["input"]["runtime"]=json!({"type":"profile","directory":d.path(),"name":"personal"});request["input"]["overrides"]=json!({"account":"synthetic-account"});request["config"]["setup_endpoint"]=endpoint(&setup);
 let child=spawn(&request);let start=Instant::now();while !d.path().join("waiting.pid").exists(){assert!(start.elapsed()<Duration::from_secs(5));std::thread::sleep(Duration::from_millis(10));}
 let pid:i32=std::fs::read_to_string(d.path().join("waiting.pid")).unwrap().parse().unwrap();unsafe{libc::kill(child.id() as i32,libc::SIGTERM);}
 let result=child.wait_with_output().unwrap();assert!(!result.status.success());assert!(result.stdout.is_empty());assert!(start.elapsed()<Duration::from_secs(10));assert_eq!(unsafe{libc::kill(pid,0)},-1);
 let record:Value=error_test::terminal(&result.stderr).unwrap();assert_eq!(record["component"],"mrc-submit");
}

#[test]
fn public_summary_policy_is_preserved_when_transferring_to_run() {
 for summary in ["none", "concise", "detailed"] {
  let dir = tempfile::tempdir().unwrap();
  let mut input = request(dir.path());
  input["input"]["runtime"]["definition"]["execution"]["settings"]["reasoning_summary"] = json!(summary);
  let output = spawn(&input).wait_with_output().unwrap();
  assert_eq!(output.status.code(), Some(7), "{}", String::from_utf8_lossy(&output.stderr));
  let result: Value = serde_json::from_slice(&output.stdout).unwrap();
  assert_eq!(result["summary"], summary);
 }
}

#[test]
fn output_schema_override_reaches_execution_without_changing_prompt_or_instructions() {
 let d=tempfile::tempdir().unwrap();let mut request=request(d.path());
 let format=json!({"type":"json_schema","name":"answer","strict":true,"schema":{"type":"unsupported-on-purpose","vendor_option":1}});
 request["input"]["overrides"]=json!({"output_format":format});
 let output=spawn(&request).wait_with_output().unwrap();
 assert_eq!(output.status.code(),Some(7),"{}",String::from_utf8_lossy(&output.stderr));
 let result:Value=serde_json::from_slice(&output.stdout).unwrap();
 assert_eq!(result["output_format"],format);assert_eq!(result["prompt_bytes"],5);
 assert_eq!(result["history"],json!([]));
 assert_eq!(result["instructions"],request["input"]["runtime"]["definition"]["execution"]["settings"]["instructions"]);
}

#[test]
fn goal_workdir_overrides_execution_default_but_not_local_launch_directory() {
 for goal_path in [Some("/remote-only/workspace"),None] {
  let d=tempfile::tempdir().unwrap();let mut request=request(d.path());
  request["input"]["runtime"]["definition"]["execution"]["workdir"]=json!("/profile/default");
  let goal=json!({"id":"goal-id","revision":3,"name":"remote","instructions":"work","scope_id":"scope","runtime_ref":"default","locations":[],"account":"synthetic-account","model":"test-model","reasoning_effort":"low"});
  std::fs::write(d.path().join("goal.json"),serde_json::to_vec(&goal).unwrap()).unwrap();
  std::fs::write(d.path().join("paths.json"),json!(goal_path.map(|path|vec![json!({"id":"cwd","path":path,"working_directory":true})]).unwrap_or_default()).to_string()).unwrap();
  let source=d.path().join("goal.py");
  std::fs::write(&source,r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline())
g=json.loads(pathlib.Path(__file__).with_name('goal.json').read_text())
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=dict(goal=g) if r['operation']=='goal_get' else dict(goal_id=g['id'],entries=json.loads(pathlib.Path(__file__).with_name('paths.json').read_text())))))
"#).unwrap();
  request["input"]["selection"]=json!({"type":"goal","endpoint":endpoint(&source),"config":{"database_path":"/tmp/fixture-goals.sqlite"},"goal":{"id":"goal-id"},"expected_revision":3});
  std::fs::write(d.path().join("run.py"),r#"import json,sys,os
r=json.loads(sys.stdin.readline())
print(json.dumps(dict(config=r['config'],input=r['input'],cwd=os.getcwd())))
"#).unwrap();
  let output=spawn(&request).wait_with_output().unwrap();
  assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
  let result:Value=serde_json::from_slice(&output.stdout).unwrap();
  assert_eq!(result["cwd"],json!(d.path()));
  assert_eq!(result["config"]["workdir"],goal_path.unwrap_or("/"));
  assert_eq!(result["input"]["items"][0]["message"]["content"],"hello");
  let instructions=result["config"]["settings"]["instructions"].as_str().unwrap();
  assert!(instructions.contains("# Goal instructions\n\nwork"));
  assert_eq!(instructions.contains("# Goal locations"),goal_path.is_some());
  assert_eq!(instructions.contains("/remote-only"),goal_path.is_some());
 }
}

#[test]
fn resolved_selection_emits_raw_provenance_and_effective_workdir_without_credentials() {
 use std::{io::Read,os::unix::net::UnixListener};
 for profile in [false,true] {
  let d=tempfile::tempdir().unwrap();let mut request=request(d.path());
  request["input"]["runtime"]["definition"]["execution"]["workdir"]=json!("/remote/tool-workdir");
  request["input"]["runtime"]["definition"]["execution"]["max_turns"]=json!(64);
  if profile {
   let runtime=request["input"]["runtime"]["definition"].clone();
   let setup=d.path().join("setup.py");
   std::fs::write(&setup,format!(r#"import json,sys
r=json.loads(sys.stdin.readline())
runtime=json.loads({:?})
if r['operation']=='profile_auth_get':
 print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(name='personal',revision='a'*64,endpoint=runtime['auth_endpoint'],directory='/test/auth'))));sys.exit(0)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(name='personal',revision='a'*64,writable=True,document=runtime,runtime=runtime,metadata=dict(description='synthetic')))))
"#,runtime.to_string())).unwrap();
   request["input"]["runtime"]=json!({"type":"profile","directory":d.path(),"name":"personal"});
   request["input"]["overrides"]=json!({"account":"synthetic-account"});
   request["config"]["setup_endpoint"]=endpoint(&setup);
  }
  let path=d.path().join("facts.sock");let listener=UnixListener::bind(&path).unwrap();listener.set_nonblocking(true).unwrap();
  request["output_targets"]=json!([{"id":"facts","socket_path":path,"select":{"kinds":["data"],"components":["mrc-submit"],"surfaces":["selection.resolved"]}}]);
  let receiver=std::thread::spawn(move||{
   let deadline=Instant::now()+Duration::from_secs(5);
   let mut stream=loop {match listener.accept(){Ok((stream,_))=>break stream,Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>{assert!(Instant::now()<deadline,"no selection fact");std::thread::sleep(Duration::from_millis(5));},Err(e)=>panic!("{e}")}};
   stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();let mut bytes=Vec::new();stream.read_to_end(&mut bytes).unwrap();bytes
  });
  let output=spawn(&request).wait_with_output().unwrap();assert_eq!(output.status.code(),Some(7),"{}",String::from_utf8_lossy(&output.stderr));
  let bytes=receiver.join().unwrap();let record:Value=serde_json::from_slice(&bytes).unwrap();
  assert_eq!(record["component"],"mrc-submit");assert_eq!(record["surface"],"selection.resolved");
  let fact=&record["values"][""];assert_eq!(fact["workdir"],"/remote/tool-workdir");assert_eq!(fact["max_model_invocations"],64);
  assert_eq!(fact["runtime"]["source"],if profile{"profile"}else{"snapshot"});
  if profile {assert_eq!(fact["runtime"]["name"],"personal");assert_eq!(fact["runtime"]["revision"],"a".repeat(64));}
  assert!(fact.get("credentials").is_none());assert!(fact.get("model").is_none());assert!(fact.get("account").is_none());
 }
}

#[test]
fn goal_path_index_drives_workdir_and_is_forwarded_to_context() {
 { let operation="run";
  let d=tempfile::tempdir().unwrap();let mut request=request(d.path());
  let goal=json!({"id":"goal-id","revision":3,"name":"project","instructions":"work","scope_id":"scope","runtime_ref":"default","locations":[],"account":"synthetic-account","model":"test-model","reasoning_effort":"low"});
  let paths=json!([{"id":"local","path":"/example/project","working_directory":true,"description":"Development"},{"id":"remote","path":"web:/var/www/mrc","working_directory":false}]);
  std::fs::write(d.path().join("goal.json"),goal.to_string()).unwrap();
  std::fs::write(d.path().join("paths.json"),paths.to_string()).unwrap();
  let source=d.path().join("goal.py");
  std::fs::write(&source,r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline()); p=pathlib.Path(__file__).parent
g=json.loads((p/'goal.json').read_text())
result=dict(goal=g) if r['operation']=='goal_get' else dict(goal_id=g['id'],entries=json.loads((p/'paths.json').read_text()))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=result)))
"#).unwrap();
  let context=d.path().join("context.py");
  std::fs::write(&context,r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline()); p=pathlib.Path(__file__).parent
assert r['input']['paths']==[{k:v for k,v in item.items() if k!='id'} for item in json.loads((p/'paths.json').read_text())]
assert '/example/project' not in r['input']['instructions']
result=dict(instructions=r['input']['instructions'],input=[dict(type='message',message=dict(role='user',content=r['input']['prompt']))],sources=dict(scope_id='scope',policies=[],history=dict(after_ordinal=0,through_ordinal=0,complete=True,interactions=[])),budget=dict(unit='serialized_utf8_bytes',limit=10000,used=1,source_bytes=0),replay=dict(format='openai_responses_v1',projection='conversation_v1',excluded_developer_messages=0,excluded_readable_reasoning=0,excluded_interactions=[]))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=result)))
"#).unwrap();
  let runtime=&mut request["input"]["runtime"]["definition"];
  runtime["context"]=json!({"history":{"mode":"full"},"endpoint":endpoint(&context),"policies":[],"config":{"state":{"endpoint":{"command":"/unused","args":[]},"config":{"database_path":"/unused"}},"replay_format":"openai_responses_v1","budget_bytes":10000,"max_source_bytes":10000,"history_page_size":10,"max_history_interactions":10}});
  std::fs::write(d.path().join("run.py"),r#"import json,sys
r=json.loads(sys.stdin.readline()); assert r['config']['return_context'] is False
print(json.dumps(r))
"#).unwrap();
  request["input"]["selection"]=json!({"type":"goal","endpoint":endpoint(&source),"config":{"database_path":"/tmp/fixture-goals.sqlite"},"goal":{"id":"goal-id"}});
  request["operation"]=json!(operation);
  let output=spawn(&request).wait_with_output().unwrap();
  assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
  let result:Value=serde_json::from_slice(&output.stdout).unwrap();
  let workdir=&result["config"]["workdir"];
  assert_eq!(workdir,"/example/project");
  { assert_eq!(result["input"]["turn_number"],1); assert_eq!(result["input"]["items"][0]["message"]["content"],"hello"); }
 }
}

#[test]
fn runtime_tool_references_are_resolved_once_and_frozen_for_run(){
 let d=tempfile::tempdir().unwrap();let mut request=request(d.path());
 let mut runtime=request["input"]["runtime"]["definition"].clone();
 runtime["tool_directory"]=json!(d.path());
 let setup=d.path().join("setup.py");std::fs::write(&setup,r#"import json,sys,pathlib
p=pathlib.Path(__file__).parent;r=json.loads(sys.stdin.readline());op=r['operation']
with (p/'reads').open('a') as f:f.write(op+'\n')
if op=='profile_auth_get':
 runtime=json.loads((p/'runtime.json').read_text());result=dict(name='shared',revision='a'*64,endpoint=runtime['auth_endpoint'],directory='/test/auth')
elif op=='profile_get':
 runtime=json.loads((p/'runtime.json').read_text());result=dict(name='shared',revision='a'*64,writable=True,document=runtime,runtime=runtime,metadata=dict(description='shared infrastructure'))
else:
 assert op=='tool_profile_get';assert r['input']['account'] is None
 name=r['input']['name'];definition=dict(tool_binaries=['/executor/'+name],tool_config={'/executor/'+name:dict(setting=name)})
 result=dict(name=name,revision='b'*64,document=definition,definition=definition)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#).unwrap();
 std::fs::write(d.path().join("run.py"),r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline());assert 'tools' not in r['config'];assert 'tool_profile' not in r['config']
# Changing saved selections after preparation cannot change this received snapshot.
pathlib.Path(__file__).with_name('runtime.json').write_text('{}')
print(json.dumps(r['config']))
"#).unwrap();
 request["input"]["runtime"]=json!({"type":"profile","directory":d.path(),"name":"shared"});
 request["input"]["overrides"]=json!({"account":"synthetic-account"});request["config"]["setup_endpoint"]=endpoint(&setup);
 for name in ["development","writing"] {
  runtime["tool_profiles"]=json!([{"name":name,"expected_revision":"b".repeat(64)}]);
  std::fs::write(d.path().join("runtime.json"),runtime.to_string()).unwrap();
  let output=spawn(&request).wait_with_output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
  let actual:Value=serde_json::from_slice(&output.stdout).unwrap();
  assert_eq!(actual["tool_binaries"],json!([format!("/executor/{name}")]));assert_eq!(actual["tool_config"],json!({format!("/executor/{name}"):{"setting":name}}));
  assert_eq!(actual["turn_endpoint"],runtime["execution"]["turn_endpoint"]);
 }
 assert_eq!(std::fs::read_to_string(d.path().join("reads")).unwrap(),"profile_auth_get\nprofile_get\ntool_profile_get\nprofile_auth_get\nprofile_get\ntool_profile_get\n");
 runtime["tool_profiles"][0]["expected_revision"]=json!("c".repeat(64));
 std::fs::write(d.path().join("runtime.json"),runtime.to_string()).unwrap();
 let out=spawn(&request).wait_with_output().unwrap();assert!(!out.status.success());assert!(out.stdout.is_empty());assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"],"conflict");
 // An empty reference list needs no tool-profile lookup.
 runtime["tool_profiles"]=json!([]);
 std::fs::write(d.path().join("runtime.json"),runtime.to_string()).unwrap();
 let out=spawn(&request).wait_with_output().unwrap();assert!(out.status.success());assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["tool_binaries"],json!([]));
 assert_eq!(std::fs::read_to_string(d.path().join("reads")).unwrap().lines().last(),Some("profile_get"));
}

#[test]
fn goal_submission_uses_selected_runtime_tool_profiles(){
 let d=tempfile::tempdir().unwrap();let mut request=request(d.path());
 let goal=json!({"id":"goal-id","revision":0,"name":"/remote","instructions":"work","scope_id":"scope","runtime_ref":"default","locations":[],"account":"synthetic-account","model":"test-model","reasoning_effort":"low"});
 let source=d.path().join("goal.py");
 std::fs::write(&source,r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline());g=json.loads(pathlib.Path(__file__).with_name('goal.json').read_text())
result=dict(goal=g) if r['operation']=='goal_get' else dict(goal_id=g['id'],entries=[])
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=result)))
"#).unwrap();
 let setup=d.path().join("setup.py");
 std::fs::write(&setup,r#"import json,sys
r=json.loads(sys.stdin.readline());assert r['operation']=='tool_profile_get'
name=r['input']['name']
if name=='missing':sys.exit(1)
definition=dict(tool_binaries=['/executor/'+name],tool_config={})
result=dict(name=name,revision='a'*64,document=definition,definition=definition)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=result)))
"#).unwrap();
 std::fs::write(d.path().join("run.py"),r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline())
# The prepared request is independent of later Goal changes.
pathlib.Path(__file__).with_name('goal.json').write_text('{}')
print(json.dumps(r['config']))
"#).unwrap();
 request["input"]["selection"]=json!({"type":"goal","endpoint":endpoint(&source),"config":{"database_path":"/tmp/fixture-goals.sqlite"},"goal":{"id":"goal-id"}});
 request["input"]["runtime"]["definition"]["tool_directory"]=json!(d.path());
 request["config"]["setup_endpoint"]=endpoint(&setup);
 for (profiles,expected) in [(json!([{"name":"programming"}]),json!(["/executor/programming"])),
     (json!([{"name":"server1-programming"},{"name":"server1-runtime-management"}]),json!(["/executor/server1-programming","/executor/server1-runtime-management"])),
     (json!([]),json!([]))] {
  request["input"]["runtime"]["definition"]["tool_profiles"]=profiles;
  std::fs::write(d.path().join("goal.json"),goal.to_string()).unwrap();
  let out=spawn(&request).wait_with_output().unwrap();assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
  let actual:Value=serde_json::from_slice(&out.stdout).unwrap();assert_eq!(actual["tool_binaries"],expected);
 }
 // Failed saved profile lookup never falls back to local/default tools or invokes Run.
 request["input"]["runtime"]["definition"]["tool_profiles"]=json!([{"name":"missing"}]);std::fs::write(d.path().join("goal.json"),goal.to_string()).unwrap();
 let out=spawn(&request).wait_with_output().unwrap();assert!(!out.status.success());assert!(out.stdout.is_empty());
 assert_eq!(std::fs::read_to_string(d.path().join("goal.json")).unwrap(),goal.to_string());
}

#[test]
fn inactive_goal_rejects_before_context_profile_resolution_or_run_transfer() {
 let d=tempfile::tempdir().unwrap();let mut input=request(d.path());
 let leaf=d.path().join("goal.py");
 std::fs::write(&leaf,r#"import json,sys
r=json.loads(sys.stdin.readline());assert r['operation']=='goal_get'
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(goal=dict(id='inactive',active=False,revision=2,name='/inactive',instructions='test',locations=[],scope_id='s',runtime_ref='test')))))
"#).unwrap();
 input["input"]["selection"]=json!({"type":"goal","endpoint":endpoint(&leaf),"config":{"database_path":"/tmp/fixture-goals.sqlite"},"goal":{"id":"inactive"}});
 input["input"]["runtime"]=json!({"type":"profile","directory":d.path(),"name":"test"});
 let output=spawn(&input).wait_with_output().unwrap();
 assert_eq!(output.status.code(),Some(1));assert!(output.stdout.is_empty());
 let error:Value=error_test::terminal(&output.stderr).unwrap();assert_eq!(error["code"],"goal_inactive");
}


fn emergency_records(directory:&std::path::Path)->Vec<Value>{
 let path=directory.join("emergency-state/mrc/emergency");
 if !path.exists(){return vec![];}
 std::fs::read_dir(path).unwrap().flat_map(|entry|{
  std::fs::read_to_string(entry.unwrap().path()).unwrap().lines().map(|line|serde_json::from_str(line).unwrap()).collect::<Vec<Value>>()
 }).collect()
}
#[test]
fn error_verification_failure_is_the_last_emergency_and_blocks_transfer(){
 let directory=tempfile::tempdir().unwrap();let mut input=request(directory.path());
 let socket=directory.path().join("absent.sock");
 input["input"]["runtime"]["definition"]["error_socket"]=json!(socket);
 let output=spawn(&input).wait_with_output().unwrap();
 assert_eq!(output.status.code(),Some(1));assert!(output.stdout.is_empty());
 let records=emergency_records(directory.path());assert_eq!(records.len(),1);
 assert_eq!(records[0]["component"],"mrc-submit");assert_eq!(records[0]["phase"],"error_verification");
 assert_eq!(records[0]["trace_id"],TRACE);assert_eq!(records[0]["facts"]["socket_path"],json!(socket));
 assert_eq!(records[0]["facts"]["native"]["errno"],2);
}
fn pong_once(path:&std::path::Path)->std::thread::JoinHandle<()>{
 use std::os::unix::net::UnixListener;
 let listener=UnixListener::bind(path).unwrap();
 std::thread::spawn(move||{
  use std::io::BufRead;
  let(mut stream,_)=listener.accept().unwrap();let mut bytes=String::new();
  std::io::BufReader::new(stream.try_clone().unwrap()).read_line(&mut bytes).unwrap();
  let request:Value=serde_json::from_str(&bytes).unwrap();assert_eq!(request["operation"],"ping");
  writeln!(stream,"{}",json!({"protocol":"mrc-error-store","version":1,"request_id":request["request_id"],"status":"ok","result":{"ready":true}})).unwrap();
 })
}
#[test]
fn verified_selection_reaches_local_run_without_an_emergency_fallback(){
 let directory=tempfile::tempdir().unwrap();let mut input=request(directory.path());
 std::fs::write(directory.path().join("run.py"),"import os,json,sys\nsys.stdin.readline()\nprint(json.dumps(dict(socket=os.environ.get('MRC_ERROR_SOCKET'))))\n").unwrap();
 let socket=directory.path().join("error.sock");let worker=pong_once(&socket);
 input["input"]["runtime"]["definition"]["error_socket"]=json!(socket);
 let output=spawn(&input).wait_with_output().unwrap();worker.join().unwrap();
 assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let result:Value=serde_json::from_slice(&output.stdout).unwrap();assert_eq!(result["socket"],json!(socket));
 assert!(emergency_records(directory.path()).is_empty());
 // Even after the service disappears, failures following the successful ping
 // must not create emergency records. This is not an archive-delivery fallback.
 std::fs::remove_file(&socket).unwrap();let worker=pong_once(&socket);
 input["input"]["runtime"]["definition"]["run_endpoint"]=json!({"command":"/missing-executable","args":[]});
 let output=spawn(&input).wait_with_output().unwrap();worker.join().unwrap();
 assert_eq!(output.status.code(),Some(1));assert!(emergency_records(directory.path()).is_empty());
}
#[test]
fn disabled_capture_overrides_inherited_selection_and_is_not_an_emergency(){
 let directory=tempfile::tempdir().unwrap();let mut input=request(directory.path());
 std::fs::write(directory.path().join("run.py"),"import os,sys\nsys.stdin.readline()\nassert 'MRC_ERROR_SOCKET' not in os.environ\n").unwrap();
 let mut child=Command::new(BIN).env("XDG_STATE_HOME",directory.path().join("emergency-state"))
  .env("MRC_ERROR_SOCKET","invalid inherited client selection").arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
 writeln!(child.stdin.take().unwrap(),"{input}").unwrap();let output=child.wait_with_output().unwrap();
 assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));assert!(emergency_records(directory.path()).is_empty());
 input["input"]["runtime"]["definition"]["run_endpoint"]=json!({"command":"/missing-executable","args":[]});
 assert_eq!(spawn(&input).wait_with_output().unwrap().status.code(),Some(1));assert!(emergency_records(directory.path()).is_empty());
}

#[test]
fn submitter_provenance_reaches_run_recording_without_changing_message_role() {
 for actor in [json!({"kind":"user"}),json!({"kind":"model","id":"wizard"})] {
  let dir=tempfile::tempdir().unwrap();let mut request=request(dir.path());
  request["input"]["actor"]=actor.clone();
  request["input"]["submission"]=json!({"path":"queue"});
  request["input"]["runtime"]["definition"]["queue"]=json!(true);
  request["input"]["runtime"]["definition"]["recording"]=json!({"state_endpoint":{"command":"/unused-state","args":["invoke"]},"database_path":dir.path().join("state.sqlite"),"timeout_seconds":30});
  std::fs::write(dir.path().join("run.py"),r#"import json,sys
r=json.loads(sys.stdin.readline())
assert r['input']['items'][0]['message']['role']=='user'
assert r['config']['recording']['submission']['path']=='queue'
print(json.dumps(r['config']['recording']['actor']))
"#).unwrap();
  let output=spawn(&request).wait_with_output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
  assert_eq!(serde_json::from_slice::<Value>(&output.stdout).unwrap(),actor);
 }
}

#[test]
fn abandon_recovery_acknowledges_state_without_context_tools_or_run() {
 for failure in [false,true] {
  let d=tempfile::tempdir().unwrap();let mut input=request(d.path());
  let previous="550e8400-e29b-41d4-a716-446655440099";
  let source=d.path().join("recovery-goal.py");
  std::fs::write(&source,r#"import json,sys
r=json.loads(sys.stdin.readline())
g=dict(id='goal-id',active=False,revision=0,name='/recovery',instructions='test',scope_id='scope',runtime_ref='default',locations=[],account='synthetic-account')
result=dict(goal=g) if r['operation']=='goal_get' else dict(goal_id=g['id'],entries=[])
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#).unwrap();
  let state=d.path().join("recover-state.py");
  std::fs::write(&state,format!(r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline())
assert r['operation']=='interaction_recover'
assert r['input']==dict(trace_id='{previous}',scope_id='scope')
p=pathlib.Path(__file__).parent
(p/'ack-request.json').write_text(json.dumps(r))
if {failure}: sys.exit(1)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(trace_id='{previous}',scope_id='scope',interaction_id='prior-interaction'))))
"#,failure=if failure{"True"}else{"False"})).unwrap();
  input["operation"]=json!("recover");
  input["input"]["selection"]=json!({"type":"goal","endpoint":endpoint(&source),"config":{"database_path":"/tmp/fixture-goals.sqlite"},"goal":{"id":"goal-id"}});
  input["input"]["submission"]=json!({"path":"queue","previous_trace_id":previous});
  // Keep an otherwise valid tools selection; unavailable executable proves no resolution is attempted.
  input["input"]["runtime"]["definition"]["tool_directory"]=json!(d.path());
  input["input"]["runtime"]["definition"]["tool_profiles"]=json!([{"name":"missing"}]);
  input["input"]["runtime"]["definition"]["recording"]=json!({"state_endpoint":endpoint(&state),"database_path":d.path().join("state.sqlite"),"timeout_seconds":3});
  let output=spawn(&input).wait_with_output().unwrap();
  assert_eq!(output.status.code(),Some(if failure{1}else{0}),"{}",String::from_utf8_lossy(&output.stderr));
  assert!(output.stdout.is_empty());
  assert!(d.path().join("ack-request.json").exists());
 }
}


#[test]
fn state_placement_rejects_unproven_callers_before_recovery_or_context() {
 for profile in [false,true] {
  for case in ["context","run","both","nested_state","recover","database","state_endpoint","state_route"] {
   let dir=tempfile::tempdir().unwrap();let mut input=request(dir.path());
   let unexpected=dir.path().join("must-not-call.py");
   std::fs::write(&unexpected,"import pathlib,sys\npathlib.Path(__file__).with_name('unexpected-call').touch()\nsys.exit(1)\n").unwrap();
   let ssh=dir.path().join("must-not-ssh");
   std::fs::write(&ssh,"#!/usr/bin/python3\nimport pathlib,sys\npathlib.Path(__file__).with_name('unexpected-call').touch()\nsys.exit(1)\n").unwrap();
   use std::os::unix::fs::PermissionsExt;
   std::fs::set_permissions(&ssh,std::fs::Permissions::from_mode(0o700)).unwrap();
   let connection=json!({"ssh_binary":ssh,"config_file":"/dev/null","destination":"same-alias"});
   input["input"]["selection"]=json!({"type":"scoped","scope_id":"scope","instructions":"","paths":[]});
   input["input"]["submission"]=json!({"path":"queue","previous_trace_id":"550e8400-e29b-41d4-a716-446655440001"});
   let runtime=&mut input["input"]["runtime"]["definition"];
   runtime["queue"]=json!(true);
   runtime["tool_directory"]=json!(dir.path());
   runtime["tool_profiles"]=json!([{"name":"must-not-resolve"}]);
   runtime["run_endpoint"]=endpoint(&unexpected);
   let mut state=endpoint(&unexpected);
   if case=="nested_state"{state["ssh"]=connection.clone();}
   runtime["context"]=json!({"endpoint":endpoint(&unexpected),"policies":[],"config":{"state":{"endpoint":state,"config":{"database_path":"/same/path.sqlite"}},"replay_format":"openai_responses_v1","budget_bytes":10000,"max_source_bytes":10000,"history_page_size":10,"max_history_interactions":10}});
   runtime["recording"]=json!({"state_endpoint":state,"database_path":"/same/path.sqlite","timeout_seconds":3});
   let field=match case {
    "context"|"nested_state"=>{
     runtime["context"]["endpoint"]["ssh"]=connection.clone();
     "runtime.context.endpoint.ssh"
    },
    "database"=>{
     runtime["recording"]["database_path"]=json!("/other/path.sqlite");
     "runtime.recording.database_path"
    },
    "state_endpoint"=>{
     runtime["recording"]["state_endpoint"]["args"]=json!([unexpected,"different-state"]);
     "runtime.recording.state_endpoint"
    },
    "state_route"=>{
     runtime["recording"]["state_endpoint"]["ssh"]=connection.clone();
     "runtime.recording.state_endpoint"
    },
    _=>{
     runtime["run_endpoint"]["ssh"]=connection.clone();
     if case=="both"{runtime["context"]["endpoint"]["ssh"]=connection;}
     "runtime.run_endpoint.ssh"
    },
   };
   if case=="recover"{input["operation"]=json!("recover");}
   if profile {
    std::fs::write(dir.path().join("runtime.json"),input["input"]["runtime"]["definition"].to_string()).unwrap();
    let setup=dir.path().join("setup.py");
    std::fs::write(&setup,r#"import json,pathlib,sys
r=json.loads(sys.stdin.readline());assert r['operation'] in ('profile_auth_get','profile_get')
runtime=json.loads(pathlib.Path(__file__).with_name('runtime.json').read_text())
if r['operation']=='profile_auth_get':
 print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(name='personal',revision='a'*64,endpoint=runtime['auth_endpoint'],directory='/test/auth'))));sys.exit(0)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(name='personal',revision='a'*64,writable=True,document=runtime,runtime=runtime,metadata=dict(description='synthetic')))))
"#).unwrap();
    input["input"]["runtime"]=json!({"type":"profile","directory":dir.path(),"name":"personal"});
    input["input"]["overrides"]=json!({"account":"synthetic-account"});
    input["config"]["setup_endpoint"]=endpoint(&setup);
   }
   // Placement validation must also precede tool-profile reads.
   let output=spawn(&input).wait_with_output().unwrap();
   assert_eq!(output.status.code(),Some(1),"{case}/{profile}: {}",String::from_utf8_lossy(&output.stderr));
   assert!(output.stdout.is_empty());assert!(!dir.path().join("unexpected-call").exists());
   let report=error_test::terminal(&output.stderr).unwrap();
   assert_eq!(report["code"],"input_invalid","{case}/{profile}: {report}");
   assert_eq!(report["facts"]["phase"],"recording_validation");assert_eq!(report["facts"]["field"],field);
   assert_eq!(report["trace_id"],TRACE);assert_eq!(report["request_id"],"transfer-test");
   assert!(report["settlement"].is_null(),"known pre-transfer rejection: {report}");
  }
 }
}

#[test]
fn state_placement_allows_local_callers_with_remote_state_and_execute() {
 for operation in ["run","recover"] {
  let dir=tempfile::tempdir().unwrap();let mut input=request(dir.path());
  let ssh=dir.path().join("fixture-ssh");
  std::fs::write(&ssh,"#!/usr/bin/python3\nimport os,sys\nos.execv('/bin/sh',['/bin/sh','-c',sys.argv[-1]])\n").unwrap();
  use std::os::unix::fs::PermissionsExt;
  std::fs::set_permissions(&ssh,std::fs::Permissions::from_mode(0o700)).unwrap();
  let connection=json!({"ssh_binary":ssh,"config_file":"/dev/null","destination":"fixture-host"});
  let state=dir.path().join("state.py");
  std::fs::write(&state,r#"import json,pathlib,sys
r=json.loads(sys.stdin.readline());assert r['operation']=='interaction_recover'
pathlib.Path(__file__).with_name('recovered').touch()
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(trace_id=r['input']['trace_id'],scope_id='scope',interaction_id='prior'))))
"#).unwrap();
  let state_endpoint=json!({"command":"/usr/bin/python3","args":[state],"ssh":connection});
  let context=dir.path().join("context.py");
  std::fs::write(&context,r#"import json,sys
r=json.loads(sys.stdin.readline());i=r['input'];assert r['config']['state']['endpoint']['ssh']['destination']=='fixture-host'
result=dict(instructions=i['instructions'],input=[dict(type='message',message=dict(role='user',content=i['prompt']))],sources=dict(scope_id='scope',policies=[],history=dict(after_ordinal=0,through_ordinal=0,complete=True,interactions=[])),budget=dict(unit='serialized_utf8_bytes',limit=10000,used=1,source_bytes=0),replay=dict(format='openai_responses_v1',projection='conversation_v1',excluded_developer_messages=0,excluded_readable_reasoning=0,excluded_interactions=[]))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#).unwrap();
  input["operation"]=json!(operation);
  input["input"]["selection"]=json!({"type":"scoped","scope_id":"scope","instructions":"","paths":[]});
  input["input"]["submission"]=json!({"path":"queue","previous_trace_id":"550e8400-e29b-41d4-a716-446655440001"});
  let runtime=&mut input["input"]["runtime"]["definition"];
  runtime["queue"]=json!(true);
  runtime["context"]=json!({"history":{"mode":"full"},"endpoint":endpoint(&context),"policies":[],"config":{"state":{"endpoint":state_endpoint,"config":{"database_path":"/same/path.sqlite"}},"replay_format":"openai_responses_v1","budget_bytes":10000,"max_source_bytes":10000,"history_page_size":10,"max_history_interactions":10}});
  runtime["recording"]=json!({"state_endpoint":state_endpoint,"database_path":"/same/path.sqlite","timeout_seconds":3});
  runtime["execution"]["execute_endpoint"]["ssh"]=connection;
  if operation=="recover"{runtime["context"]=Value::Null;}
  std::fs::write(dir.path().join("run.py"),"import json,sys\nprint(json.dumps(json.loads(sys.stdin.readline())))\n").unwrap();
  let output=spawn(&input).wait_with_output().unwrap();
  assert!(output.status.success(),"{operation}: {}",String::from_utf8_lossy(&output.stderr));
  assert!(dir.path().join("recovered").exists());
  if operation=="run" {
   let prepared:Value=serde_json::from_slice(&output.stdout).unwrap();
   assert_eq!(prepared["config"]["recording"]["state_endpoint"],state_endpoint);
   assert_eq!(prepared["config"]["recording"]["scope"]["expected_history_head"],0);
   assert_eq!(prepared["config"]["execute_endpoint"]["ssh"]["destination"],"fixture-host");
  }else{assert!(output.stdout.is_empty());}
 }
}

fn failing_goal_request(dir:&std::path::Path)->Value {
 let mut input=request(dir);
 let source=dir.join("failure-goal.py");
 std::fs::write(&source,r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline())
g=json.loads(pathlib.Path(__file__).with_name('failure-goal.json').read_text())
result=dict(goal=g) if r['operation']=='goal_get' else dict(goal_id=g['id'],entries=[])
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#).unwrap();
 input["input"]["selection"]=json!({"type":"goal","endpoint":endpoint(&source),"config":{"database_path":"/tmp/fixture-goals.sqlite"},"goal":{"id":"goal-id"}});
 input["input"]["prompt"]=json!("PRIVATE PROMPT MUST NOT BE REPORTED");
 input
}
fn failure_goal()->Value {
 json!({"id":"goal-id","revision":0,"name":"/test","instructions":"work","scope_id":"scope","runtime_ref":"default","locations":[],"account":"synthetic-account","model":"test-model","reasoning_effort":"low"})
}
#[test]
fn goal_policies_are_merged_before_context_build() {
 let dir=tempfile::tempdir().unwrap();let mut input=failing_goal_request(dir.path());
 let mut goal=failure_goal();
 goal["policies"]=json!([{"document_id":"shared","revision":1},{"document_id":"local","revision":3}]);
 let goal_path=dir.path().join("failure-goal.json");
 std::fs::write(&goal_path,goal.to_string()).unwrap();
 let runtime=&mut input["input"]["runtime"]["definition"];
 let context=dir.path().join("context.py");
 std::fs::write(&context,r#"import json,pathlib,sys
r=json.loads(sys.stdin.readline()); i=r['input']
pathlib.Path(__file__).with_name('pins.json').write_text(json.dumps(i['policies']))
result=dict(instructions=i['additional_instructions'],input=[dict(type='message',message=dict(role='user',content=i['prompt']))],sources=dict(scope_id='scope',policies=[],history=dict(after_ordinal=0,through_ordinal=0,complete=True,interactions=[])),budget=dict(unit='serialized_utf8_bytes',limit=10000,used=1,source_bytes=0),replay=dict(format='openai_responses_v1',projection='conversation_v1',excluded_developer_messages=0,excluded_readable_reasoning=0,excluded_interactions=[]))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#).unwrap();
 runtime["context"]=json!({"history":{"mode":"full"},"endpoint":endpoint(&context),"policies":[{"document_id":"shared","revision":1}],"config":{"state":{"endpoint":{"command":"/unused-state","args":[]},"config":{"database_path":"/unused"}},"policy":{"endpoint":{"command":"/unused-policy","args":[]},"config":{"database_path":"/unused-policy.sqlite"}},"replay_format":"openai_responses_v1","budget_bytes":10000,"max_source_bytes":10000,"history_page_size":10,"max_history_interactions":10}});
 std::fs::write(dir.path().join("run.py"),"import json,sys\nprint(json.dumps(json.loads(sys.stdin.readline())))\n").unwrap();
 let output=spawn(&input).wait_with_output().unwrap();
 assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let pins=dir.path().join("pins.json");
 assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(&pins).unwrap()).unwrap(),goal["policies"]);
 std::fs::remove_file(&pins).unwrap();
 goal["policies"][0]["revision"]=json!(2);
 std::fs::write(&goal_path,goal.to_string()).unwrap();
 let output=spawn(&input).wait_with_output().unwrap();
 assert!(!output.status.success());assert!(!pins.exists());
 assert!(error_test::terminal(&output.stderr).unwrap()["facts"]["reason"].as_str().unwrap().contains("conflicting revisions"));
 input["input"]["runtime"]["definition"]["context"]["config"].as_object_mut().unwrap().remove("policy");
 input["input"]["runtime"]["definition"]["context"]["policies"]=json!([]);
 let output=spawn(&input).wait_with_output().unwrap();
 assert!(!output.status.success());assert!(!pins.exists());
 assert!(error_test::terminal(&output.stderr).unwrap()["facts"]["reason"].as_str().unwrap().contains("require a Policy source"));
}
#[test]
fn preparation_rejections_explain_the_failed_condition_without_request_dumps() {
 for (case,phase,field,reason) in [
  ("account","account_selection","account","destination Auth default"),
  ("database","recording_validation","runtime.recording.database_path","same State database"),
  ("endpoint","recording_validation","runtime.recording.state_endpoint","same State endpoint"),
 ] {
  let dir=tempfile::tempdir().unwrap();let mut input=failing_goal_request(dir.path());let mut goal=failure_goal();
  match case {
   "account"=>{
    goal.as_object_mut().unwrap().remove("account");
    let auth=dir.path().join("default-auth.py");
    std::fs::write(&auth,r#"import json,sys
r=json.loads(sys.stdin.readline())
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(default_account=None))))
"#).unwrap();
    input["input"]["runtime"]["definition"]["auth_endpoint"]=endpoint(&auth);
    input["input"]["runtime"]["definition"]["auth_directory"]=json!(dir.path());
   },
   _=>{
    let runtime=&mut input["input"]["runtime"]["definition"];
    runtime["context"]=json!({"endpoint":{"command":"/must-not-build-context","args":[]},"policies":[],"config":{"state":{"endpoint":{"command":"/state","args":["invoke"]},"config":{"database_path":"/state.sqlite"}},"replay_format":"openai_responses_v1","budget_bytes":10000,"max_source_bytes":10000,"history_page_size":10,"max_history_interactions":10}});
    runtime["recording"]=json!({"state_endpoint":{"command":if case=="endpoint"{"/other-state"}else{"/state"},"args":["invoke"]},"database_path":if case=="database"{"/other.sqlite"}else{"/state.sqlite"},"timeout_seconds":3});
   },
  }
  std::fs::write(dir.path().join("failure-goal.json"),goal.to_string()).unwrap();
  let output=spawn(&input).wait_with_output().unwrap();
  assert_eq!(output.status.code(),Some(1),"case {case}: {}",String::from_utf8_lossy(&output.stderr));
  assert!(output.stdout.is_empty());
  let report=error_test::terminal(&output.stderr).unwrap();
  assert_eq!(report["code"],"input_invalid");assert_eq!(report["operation"],"run");
  assert_eq!(report["trace_id"],TRACE);assert_eq!(report["request_id"],"transfer-test");
  assert_eq!(report["facts"]["goal"],json!({"id":"goal-id"}));
  assert_eq!(report["facts"]["phase"],phase);assert_eq!(report["facts"]["field"],field);
  assert!(report["facts"]["reason"].as_str().unwrap().contains(reason));
  assert_eq!(report["message"],report["facts"]["reason"]);
  assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE PROMPT"));
 }
}
#[test]
fn detailed_preparation_report_is_identical_on_stderr_and_observer_archive() {
 let dir=tempfile::tempdir().unwrap();let mut input=failing_goal_request(dir.path());
 let goal=failure_goal();
 // Retain a real post-selection validation failure, independent of model fallback.
 input["input"]["runtime"]["definition"]["recording"]=json!({"state_endpoint":{"command":"/unused-state","args":[]},"database_path":"/state.sqlite","timeout_seconds":3});
 std::fs::write(dir.path().join("failure-goal.json"),goal.to_string()).unwrap();
 let server=dir.path().join("error-server.py");
 std::fs::write(&server,r#"import base64,json,socket,pathlib
p=pathlib.Path(__file__).parent
s=socket.socket(socket.AF_UNIX);s.bind(str(p/'error.sock'));s.listen();s.settimeout(5)
data=b''
while True:
 c,_=s.accept();c.settimeout(5)
 with c:
  r=json.loads(c.makefile('rb').readline());operation=r['operation']
  i=r['input']
  if operation=='ping':result=dict(ready=True)
  else:
   if operation=='append':
    assert i['offset']==len(data)
    if not data:
     assert i['descriptor']['observer']['component']=='mrc-submit-transfer-test'
     assert i['descriptor']['expected']['component']=='mrc-submit'
    data+=base64.b64decode(i['data_base64'])
   else:
    assert operation=='settle'
    assert i['observed_bytes']==len(data) and i['eof'] is True
    assert i['process']['exit_code']==1
   result=dict(observation_id=i['observation_id'],durable_through=len(data))
  c.sendall((json.dumps(dict(protocol='mrc-error-store',version=1,request_id=r['request_id'],status='ok',result=result))+'\n').encode())
  if operation=='settle':break
(p/'retained-stderr').write_bytes(data)
"#).unwrap();
 let mut worker=Command::new("/usr/bin/python3").arg(server).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
 let start=Instant::now();while !dir.path().join("error.sock").exists(){assert!(start.elapsed()<Duration::from_secs(5));assert!(worker.try_wait().unwrap().is_none());std::thread::sleep(Duration::from_millis(5));}
 input["input"]["runtime"]["definition"]["error_socket"]=json!(dir.path().join("error.sock"));
 // Submit emits its report; Invocation's observing boundary owns retention.
 // Use the same observer as Host, without adding a Host dependency to Submit.
 let selection=mrc_invocation::observation::RetentionSelection::socket(dir.path().join("error.sock")).unwrap();
 let expected=protocol::error_store::Expected{component:Some("mrc-submit".into()),trace_id:Some(TRACE.parse().unwrap()),request_id:Some("transfer-test".into()),operation:Some("run".into()),executable:Some(BIN.into())};
 let mut observer=mrc_invocation::observation::for_request_selected("mrc-submit-transfer-test",env!("CARGO_PKG_VERSION"),expected,false,selection);
 let output=spawn(&input).wait_with_output().unwrap();
 observer.stderr_bytes(&output.stderr);
 let summary=observer.finish(true,json!({"exit_code":output.status.code()}));
 let server_output=worker.wait_with_output().unwrap();assert!(server_output.status.success(),"{}",String::from_utf8_lossy(&server_output.stderr));
 assert_eq!(summary.retention_state,protocol::observation::RetentionState::Durable);
 assert_eq!(summary.reporting_state,protocol::observation::ReportingState::Valid);
 assert_eq!(summary.acknowledged_bytes,output.stderr.len()as u64);
 assert_eq!(output.status.code(),Some(1));
 let retained=std::fs::read(dir.path().join("retained-stderr")).unwrap();
 assert_eq!(retained,output.stderr);
 let report=error_test::terminal(&retained).unwrap();
 assert_eq!(report["facts"]["field"],"runtime.context");assert_eq!(report["facts"]["phase"],"recording_validation");assert_eq!(report["facts"]["goal"]["id"],"goal-id");
 assert!(emergency_records(dir.path()).is_empty());
}

#[test]
fn goal_model_and_effort_use_override_then_goal_then_runtime() {
 // Exercise each setting independently, through both profile resolution and snapshots.
 for profile in [false,true] {
  for goal_model in [false,true] {
   for goal_effort in [false,true] {
    for override_model in [false,true] {
     for override_effort in [false,true] {
      let dir=tempfile::tempdir().unwrap();let mut input=failing_goal_request(dir.path());let mut goal=failure_goal();
      if !goal_model {goal.as_object_mut().unwrap().remove("model");}
      if !goal_effort {goal.as_object_mut().unwrap().remove("reasoning_effort");}
      std::fs::write(dir.path().join("failure-goal.json"),goal.to_string()).unwrap();
      input["input"]["runtime"]["definition"]["execution"]["settings"]["model"]=json!("runtime-model");
      input["input"]["runtime"]["definition"]["execution"]["settings"]["reasoning_effort"]=json!("medium");
      let mut overrides=json!({});
      if override_model {overrides["model"]=json!("override-model");}
      if override_effort {overrides["effort"]=json!("high");}
      input["input"]["overrides"]=overrides;
      if profile {
       std::fs::write(dir.path().join("runtime.json"),input["input"]["runtime"]["definition"].to_string()).unwrap();
       let setup=dir.path().join("setup.py");
       std::fs::write(&setup,r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline());assert r['operation'] in ('profile_auth_get','profile_get')
runtime=json.loads(pathlib.Path(__file__).with_name('runtime.json').read_text())
if r['operation']=='profile_auth_get':
 print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(name='default',revision='a'*64,endpoint=runtime['auth_endpoint'],directory='/test/auth'))));sys.exit(0)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(name='default',revision='a'*64,writable=True,document=runtime,runtime=runtime,metadata=dict(description='synthetic')))))
"#).unwrap();
       input["config"]["setup_endpoint"]=endpoint(&setup);
       input["input"]["runtime"]=json!({"type":"profile","directory":dir.path()});
      }
      let output=spawn(&input).wait_with_output().unwrap();
      assert_eq!(output.status.code(),Some(7),"{}",String::from_utf8_lossy(&output.stderr));
      assert!(output.stderr.is_empty());
      let result:Value=serde_json::from_slice(&output.stdout).unwrap();
      assert_eq!(result["model"],if override_model {"override-model"}else if goal_model {"test-model"}else {"runtime-model"});
      assert_eq!(result["effort"],if override_effort {"high"}else if goal_effort {"low"}else {"medium"});
     }
    }
   }
  }
 }
}
