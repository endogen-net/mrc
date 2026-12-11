//! Destination Auth is shared by manual and tool-driven preparation.
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Stdio},path::Path};
use protocol::validation::Validate;
const TRACE:&str="550e8400-e29b-41d4-a716-446655440000";
fn endpoint(p:&Path)->Value{json!({"command":"/usr/bin/python3","args":[p]})}
fn fixture(d:&Path)->Value{
 let script=d.join("owner.py");
 std::fs::write(&script,r#"import json,sys,pathlib
r=json.loads(sys.stdin.readline());p=pathlib.Path(__file__).parent
with (p/'calls').open('a') as f:f.write(r['operation']+'\n')
op=r['operation']; runtime=json.loads((p/'runtime.json').read_text())
if op=='goal_get':
 result=dict(goal=dict(id='destination',revision=0,name='/destination',instructions='',scope_id='scope',runtime_ref='target',locations=[],account=json.loads((p/'goal-account').read_text())))
elif op=='goal_path_list': result=dict(goal_id='destination',entries=[])
elif op=='profile_auth_get': result=dict(name='target',revision='a'*64,endpoint=runtime['auth_endpoint'],directory=runtime['auth_directory'])
elif op=='default_get':
 assert r['config']['directory']=='/destination/auth'
 result=dict(default_account='destination-default')
elif op=='profile_get':
 runtime['account']=r['input']['account']
 result=dict(name='target',revision=('b' if (p/'drift').exists() else 'a')*64,writable=True,document=runtime,runtime=runtime,metadata=dict(description='test'))
elif op=='run':
 print(json.dumps(r['config']['credentials']));sys.exit(0)
else: raise AssertionError(op)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r.get('request_id'),result=result)))
"#).unwrap();
 let runtime=json!({"account":"runtime-account-not-caller","auth_endpoint":endpoint(&script),"auth_directory":"/destination/auth","run_endpoint":endpoint(&script),"execution":{"settings":{"model":"test","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"},"turn_endpoint":{"command":"/unused-turn","args":[]},"execute_endpoint":{"command":"/unused-execute","args":[]},"runtime":{"gate_sockets":{}},"request_timeout_seconds":0,"tool_timeout_seconds":0}});
 std::fs::write(d.join("runtime.json"),runtime.to_string()).unwrap();
 std::fs::write(d.join("goal-account"),"null").unwrap();
 let r=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"run","input":{"selection":{"type":"goal","endpoint":endpoint(&script),"config":{"database_path":"/test/goals"},"goal":{"id":"destination"}},"runtime":{"type":"profile","directory":d,"name":null},"prompt":"test"},"config":{"setup_endpoint":endpoint(&script),"consolidate_endpoint":{"command":"/unused","args":[]}}});
 let typed:mrc_wire_session::submit::Request=serde_json::from_value(r.clone()).unwrap();typed.validate().unwrap();r
}
fn run(r:&Value)->std::process::Output{
 let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-submit")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
 writeln!(child.stdin.take().unwrap(),"{r}").unwrap();child.wait_with_output().unwrap()
}
#[test] fn manual_and_tool_submission_choose_the_same_destination_auth(){
 let d=tempfile::tempdir().unwrap();let tool=fixture(d.path());
 let mut manual=tool.clone();manual["config"]["auth_endpoint"]=json!({"command":"/must-not-use-caller-auth","args":[]});manual["config"]["auth_directory"]=json!("/caller/auth");
 for r in [tool,manual]{let out=run(&r);assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));let c:Value=serde_json::from_slice(&out.stdout).unwrap();assert_eq!(c["source"]["account_id"],"destination-default");assert_eq!(c["source"]["directory"],"/destination/auth");}
}
#[test] fn explicit_then_goal_account_and_revision_drift(){
 let d=tempfile::tempdir().unwrap();let mut r=fixture(d.path());std::fs::write(d.path().join("goal-account"),"\"goal-account\"").unwrap();
 for account in [None,Some("explicit-account")]{r["input"]["overrides"]=json!({"account":account});let out=run(&r);assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));let c:Value=serde_json::from_slice(&out.stdout).unwrap();assert_eq!(c["source"]["account_id"],account.unwrap_or("goal-account"));}
 assert!(!std::fs::read_to_string(d.path().join("calls")).unwrap().contains("default_get"));
 std::fs::write(d.path().join("drift"),"").unwrap();let out=run(&r);assert!(!out.status.success());assert!(out.stdout.is_empty());assert!(String::from_utf8_lossy(&out.stderr).contains("conflict"));
}
