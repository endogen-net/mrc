//! Real Run -> Turn -> Execute -> exec, synthetic Auth and local Responses server.
//! Build those four binaries and mrc-error into CARGO_TARGET_DIR before running.
use base64::Engine;
use serde_json::{Value,json};
use std::{fs,io::{BufRead,BufReader,Write},process::{Child,Command,Output,Stdio},time::{Duration,Instant}};
mod support;
const RUN:&str=env!("CARGO_BIN_EXE_mrc-run");
const AUTH:&str=r#"
import json,sys,pathlib,time,uuid
r=json.loads(sys.stdin.readline()); root=pathlib.Path(sys.argv[1]); mode=sys.argv[2]
assert r['operation']=='credentials' and r['input']=={'account_id':'selected-account'}
p=root/'auth-count'; n=int(p.read_text())+1 if p.exists() else 1; p.write_text(str(n))
if (mode=='wait' and n==3) or mode=='direct-wait':
 (root/'renewing').touch(); time.sleep(60)
if mode=='fail' and n==3:
 print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(uuid.uuid4()),instance_id=str(uuid.uuid4()),component='mrc-auth',component_version='test',timestamp_ms=1,trace_id=r['trace_id'],request_id=r['request_id'],level='error',disposition='terminal',code='login_required',message='fixture login required',facts_version=1,facts={},outcome='failed')),file=sys.stderr)
 sys.exit(1)
expiry=int(time.time())+(2 if mode not in ('valid','unauthorized','forbidden') and n==2 else 300)
if mode=='expired' and n==3: expiry=1
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(account_id='selected-account',access_token='fixture-bearer-'+str(n),expires_at=expiry))))
"#;
const SERVER:&str=r#"
import json,sys,pathlib,time,http.server
root=pathlib.Path(sys.argv[1]); mode=sys.argv[2]; requests=[]
class Handler(http.server.BaseHTTPRequestHandler):
 def log_message(self,*a): pass
 def do_POST(self):
  raw=self.rfile.read(int(self.headers['content-length'])); body=json.loads(raw)
  requests.append(dict(time=time.monotonic(),raw=raw.decode(),body=body,authorization=self.headers['authorization']))
  (root/'requests.json').write_text(json.dumps(requests))
  n=len(requests)
  if n==1 and not mode.startswith('direct-'):
   args=dict(command='echo ran >> tool-runs',cwd=str(root),max_output_bytes=1024)
   output=[dict(type='function_call',status='completed',id='fc1',call_id='one',name='exec',arguments=json.dumps(args))]
   event=dict(type='response.completed',response=dict(status='completed',output=output))
  elif n==2 or mode.startswith('direct-'):
   if mode in ('unauthorized','forbidden'):
    payload=b'credential rejected'; self.send_response(401 if mode=='unauthorized' else 403); self.send_header('content-length',str(len(payload))); self.end_headers(); self.wfile.write(payload); return
   event=dict(type='error',error=dict(code='server_is_overloaded',message='overload '+self.headers['authorization'],headers={'retry-after':'3'}))
  else:
   output=[dict(type='message',id='msg',status='completed',role='assistant',content=[dict(type='output_text',text='finished',annotations=[])])]
   event=dict(type='response.completed',response=dict(status='completed',output=output))
  payload=('data: '+json.dumps(event)+'\n\n').encode()
  self.send_response(200); self.send_header('content-type','text/event-stream'); self.send_header('content-length',str(len(payload))); self.end_headers(); self.wfile.write(payload)
server=http.server.HTTPServer(('127.0.0.1',0),Handler)
print(server.server_address[1],flush=True); server.serve_forever()
"#;
struct Server(Child);
impl Drop for Server {fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}}
struct Fixture {_server:Server,_error:Server,dir:tempfile::TempDir,request:Value}
impl Fixture {
 fn new(mode:&str)->Self {
  let dir=tempfile::tempdir().unwrap();
  let error=Server(Command::new(support::binary("error/target/debug/mrc-error")).args(["serve","--socket"]).arg(dir.path().join("err.sock")).arg("--directory").arg(dir.path().join("archive"))
    .env_remove("MRC_ERROR_SOCKET").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
  let ready=Instant::now()+Duration::from_secs(5);
  while std::os::unix::net::UnixStream::connect(dir.path().join("err.sock")).is_err(){assert!(Instant::now()<ready,"Error fixture not ready");std::thread::sleep(Duration::from_millis(10));}
  fs::write(dir.path().join("auth.py"),AUTH).unwrap();fs::write(dir.path().join("server.py"),SERVER).unwrap();
  let mut server=Command::new("python3").arg("-u").arg(dir.path().join("server.py")).arg(dir.path()).arg(mode).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
  let mut port=String::new();BufReader::new(server.stdout.take().unwrap()).read_line(&mut port).unwrap();
  let source=json!({"directory":dir.path(),"account_id":"selected-account","endpoint":{"command":"/usr/bin/python3","args":[dir.path().join("auth.py"),dir.path(),mode]}});
  let credentials=if mode=="fixed" {json!({"type":"snapshot","access_token":"fixture-bearer-fixed","expires_at":now()+2})} else {json!({"type":"auth","source":source})};
  let request=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run",
    "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},
    "config":{"credentials":credentials,
      "settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
      "response_url":format!("http://127.0.0.1:{}/responses",port.trim()),
      "turn_endpoint":{"command":support::binary("turn/target/debug/mrc-turn"),"args":["invoke"]},
      "execute_endpoint":{"command":support::binary("execute/target/debug/mrc-execute"),"args":["invoke"]},
      "tool_binaries":[support::binary("tools/exec/target/debug/mrc-tool-exec")],"max_turns":3}});
  Self{dir,request,_server:Server(server),_error:error}
 }
 fn spawn(&self,executable:&std::path::Path,request:&Value)->Child {
  let mut child=Command::new(executable).arg("invoke").env("MRC_ERROR_SOCKET",self.dir.path().join("err.sock")).env_remove("MRC_ERROR_UPSTREAM")
    .stdin(Stdio::piped()).stdout(fs::File::create(self.dir.path().join("stdout")).unwrap()).stderr(fs::File::create(self.dir.path().join("stderr")).unwrap()).spawn().unwrap();
  writeln!(child.stdin.take().unwrap(),"{request}").unwrap(); child
 }
 fn start(&self)->Child {self.spawn(std::path::Path::new(RUN),&self.request)}
 fn finish(&self,mut child:Child)->Output {
  let deadline=Instant::now()+Duration::from_secs(20);
  let status=loop {if let Some(s)=child.try_wait().unwrap(){break s;} if Instant::now()>deadline {let _=child.kill();let _=child.wait();panic!("fixture timed out: {}",fs::read_to_string(self.dir.path().join("stderr")).unwrap());}std::thread::sleep(Duration::from_millis(10));};
  Output{status,stdout:fs::read(self.dir.path().join("stdout")).unwrap(),stderr:fs::read(self.dir.path().join("stderr")).unwrap()}
 }
 fn count(&self)->u64 {fs::read_to_string(self.dir.path().join("auth-count")).ok().map_or(0,|s|s.parse().unwrap())}
 fn query(&self,op:&str,input:Value)->Value {mrc_invocation::archive::call(&self.dir.path().join("err.sock"),op,input).unwrap()}
 fn reports(&self,out:&Output)->Vec<Value> {
  let mut reports=reports(out);
  let page=self.query("list",json!({"trace_id":"12345678-1234-4234-8234-123456789abc","limit":100}));
  for summary in page["reports"].as_array().unwrap(){
   let record=self.query("get",json!({"report_id":summary["report_id"]}));
   let mut header=record["header"].clone();
   for attachment in record["attachments"].as_array().unwrap(){
    let mut bytes=Vec::new();
    while (bytes.len() as u64)<attachment["bytes_received"].as_u64().unwrap(){
     let chunk=self.query("read_evidence",json!({"report_id":summary["report_id"],"attachment":attachment["name"],"offset":bytes.len(),"length":65536}));
     let chunk=base64::engine::general_purpose::STANDARD.decode(chunk["data_base64"].as_str().unwrap()).unwrap();assert!(!chunk.is_empty());bytes.extend(chunk);
    }
    assert!(!String::from_utf8_lossy(&bytes).contains("fixture-bearer"));
    if attachment["name"]=="owner_facts"{header["facts"]=serde_json::from_slice(&bytes).unwrap();}
   }
   assert!(!header.to_string().contains("fixture-bearer"));reports.push(header);
  }
  reports
 }
 fn requests(&self)->Vec<Value> {serde_json::from_slice(&fs::read(self.dir.path().join("requests.json")).unwrap_or_else(|_|panic!("no provider request: {}",fs::read_to_string(self.dir.path().join("stderr")).unwrap()))).unwrap()}
 fn once(&self){assert_eq!(fs::read_to_string(self.dir.path().join("tool-runs")).unwrap(),"ran\n");}
 fn wait_for(&self,name:&str) {let deadline=Instant::now()+Duration::from_secs(12);while !self.dir.path().join(name).exists(){assert!(Instant::now()<deadline,"no {name}: {}",fs::read_to_string(self.dir.path().join("stderr")).unwrap());std::thread::sleep(Duration::from_millis(10));}}
}
fn now()->u64 {std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()}
fn reports(out:&Output)->Vec<Value> {String::from_utf8_lossy(&out.stderr).lines().map(|s|serde_json::from_str(s).unwrap()).collect()}
fn no_secrets(out:&Output){
 assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture-bearer"));
 assert!(!String::from_utf8_lossy(&out.stderr).contains("fixture-bearer"));
 for r in reports(out){if let Some(data)=r["data_base64"].as_str(){let bytes=base64::engine::general_purpose::STANDARD.decode(data).unwrap();assert!(!String::from_utf8_lossy(&bytes).contains("fixture-bearer"));}}
}
#[test]
fn expired_retry_renews_same_account_and_pending_attempt_without_replaying_tools(){
 let f=Fixture::new("rotate"); let out=f.finish(f.start());
 assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
 let product:Value=serde_json::from_slice(&out.stdout).unwrap();assert_eq!(product["result"]["turns"],2);assert_eq!(product["result"]["tool_calls_completed"],1);
 let req=f.requests();assert_eq!(req.len(),3);assert_eq!(req[1]["raw"],req[2]["raw"]);
 assert_eq!(req[1]["authorization"],"Bearer fixture-bearer-2");assert_eq!(req[2]["authorization"],"Bearer fixture-bearer-3");
 assert!(req[2]["time"].as_f64().unwrap()-req[1]["time"].as_f64().unwrap()>=3.0);
 assert_eq!(req[1]["body"]["input"].as_array().unwrap().iter().filter(|v|v["type"]=="function_call_output").count(),1);
 assert_eq!(f.count(),3);f.once();no_secrets(&out);
 let r=f.reports(&out);let renew=r.iter().find(|r|r["code"]=="credentials_renewed").unwrap();
 assert_eq!(renew["facts"]["next_attempt"],2);assert_eq!(renew["facts"]["dispatch_started"],false);assert!(renew["related"].as_array().is_some_and(|x|!x.is_empty()));
}
#[test]
fn still_valid_retry_reuses_snapshot_without_extra_auth_call(){
 let f=Fixture::new("valid");let out=f.finish(f.start());assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
 let req=f.requests();assert_eq!(req.len(),3);assert_eq!(req[1]["authorization"],req[2]["authorization"]);assert_eq!(req[1]["raw"],req[2]["raw"]);assert_eq!(f.count(),2);f.once();no_secrets(&out);
}
#[test]
fn failed_renewal_retains_native_cause_and_leaves_attempt_unsent(){
 let f=Fixture::new("fail");let out=f.finish(f.start());assert!(!out.status.success());assert_eq!(f.requests().len(),2);assert_eq!(f.count(),3);f.once();no_secrets(&out);
 let r=f.reports(&out);assert!(r.iter().any(|r|r["code"]=="login_required"));
 let failure=r.iter().find(|r|r["facts"]["retry_decision"]["reason"]=="credential_acquisition_failed_before_dispatch").unwrap();
 assert_eq!(failure["code"],"auth_failed");assert_eq!(failure["facts"]["retry_decision"]["next_attempt"],2);assert_eq!(failure["facts"]["retry_decision"]["dispatch_started"],false);assert!(failure["causes"].as_array().is_some_and(|a|!a.is_empty()));
}
#[test]
fn fixed_snapshot_expiry_is_precise_and_retry_is_unsent(){
 let f=Fixture::new("fixed");let out=f.finish(f.start());assert!(!out.status.success());assert_eq!(f.requests().len(),2);assert_eq!(f.count(),0);f.once();no_secrets(&out);
 assert!(f.reports(&out).iter().any(|r|r["code"]=="credentials_expired" && r["facts"]["retry_decision"]["dispatch_started"]==false));
}
#[test]
fn cancelled_acquisition_leaves_retry_unsent_and_does_not_repeat_tool(){
 let f=Fixture::new("wait");let child=f.start();f.wait_for("renewing");
 nix::sys::signal::kill(nix::unistd::Pid::from_raw(child.id() as i32),nix::sys::signal::Signal::SIGTERM).unwrap();
 let out=f.finish(child);assert!(!out.status.success());assert_eq!(f.requests().len(),2);assert_eq!(f.count(),3);f.once();no_secrets(&out);
 assert!(f.reports(&out).iter().any(|r|r["code"]=="cancelled"));
}
#[test]
fn expired_auth_product_is_not_used_and_retry_is_unsent(){
 let f=Fixture::new("expired");let out=f.finish(f.start());assert!(!out.status.success());assert_eq!(f.requests().len(),2);assert_eq!(f.count(),3);f.once();no_secrets(&out);
}
#[test]
fn provider_401_and_403_do_not_trigger_credential_renewal(){
 for mode in ["unauthorized","forbidden"] {
  let f=Fixture::new(mode);let out=f.finish(f.start());
  // Status itself neither refreshes credentials nor replays completed tools.
  let requests=f.requests();assert_eq!(requests.len(),2);
  assert_eq!(requests[1]["authorization"],"Bearer fixture-bearer-2");
  assert_eq!(f.count(),2);f.once();no_secrets(&out);
 }
}
#[test]
fn original_turn_deadline_wins_during_acquisition_and_leaves_retry_unsent(){
 let f=Fixture::new("direct-wait");let source=f.request["config"]["credentials"]["source"].clone();
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"turn",
  "input":{"context":[{"type":"message","message":{"role":"user","content":"hello"}}],"tools":[]},
  "config":{"credentials":{"access_token":"fixture-bearer-fixed","expires_at":now()+2},"credential_source":source,
   "settings":f.request["config"]["settings"],"response_url":f.request["config"]["response_url"],"request_timeout_seconds":4}});
 let started=Instant::now();let out=f.finish(f.spawn(&support::binary("turn/target/debug/mrc-turn"),&request));
 assert!(!out.status.success());assert!(started.elapsed()<Duration::from_secs(7));assert_eq!(f.requests().len(),1);assert_eq!(f.count(),1);no_secrets(&out);
 assert!(f.reports(&out).iter().any(|r|r["code"]=="provider_timeout" && r["facts"]["retry_decision"]["dispatch_started"]==false));
}
