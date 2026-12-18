//! Synthetic Auth rotation and provider exchanges, real Run/Execute/exec.
//! No live credentials or network access; refresh/storage policy stays in Auth.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;
mod support;
const RUN: &str = env!("CARGO_BIN_EXE_mrc-run");
const AUTH: &str = r#"
import json,sys,pathlib,time
r=json.loads(sys.stdin.readline())
assert r['operation']=='credentials' and r['input']=={'account_id':'selected-account'}
assert r['config']=={'directory':str(pathlib.Path(sys.argv[1]).parent)}
__import__('uuid').UUID(r['request_id'])
p=pathlib.Path(sys.argv[1]); mode=sys.argv[2]
n=int(p.read_text())+1 if p.exists() else 1
p.write_text(str(n))
if mode=='wait':
 time.sleep(60)
if mode in ('cancelled','limited','uncertain'):
 outcome='cancelled' if mode=='cancelled' else 'limit' if mode=='limited' else 'failed'
 record=dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],request_id=r['request_id'],timestamp_ms=1,component='mrc-auth',level='error',code='login_required',message='fixture-safe',outcome=outcome)
 if mode=='uncertain': record['settlement']='uncertain'
 print(json.dumps(record),file=sys.stderr)
 sys.exit(1)
if mode=='fail_second' and n==2:
 print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],request_id=r['request_id'],timestamp_ms=1,component='mrc-auth',level='error',code='login_required',message='fixture-safe',outcome='failed')),file=sys.stderr)
 sys.exit(1)
if mode=='malformed':
 print('secret-sentinel-not-a-product')
 sys.exit(0)
if mode=='unstructured':
 print('secret-sentinel-stderr',file=sys.stderr)
if mode=='contradictory':
 print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],request_id=r['request_id'],timestamp_ms=1,component='mrc-auth',level='error',code='login_required',message='fixture-safe',outcome='failed')),file=sys.stderr)
account='other-account' if mode=='wrong_account' else 'selected-account'
trace='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa' if mode=='wrong_trace' else r['trace_id']
expires=1 if mode=='expired' else int(time.time())+300
result=dict(account_id=account,access_token='secret-sentinel-renewed-'+str(n),expires_at=expires)
product=dict(protocol='mrc-component',version=1,trace_id=trace,request_id=r['request_id'],result=result)
print(json.dumps(product))
if mode=='two_products': print(json.dumps(product))
"#;
const PROVIDER: &str = r#"
import json,sys,pathlib
r=json.loads(sys.stdin.readline()); __import__('uuid').UUID(r['request_id']); n=r['input']['origin']['invocation']
assert r['config']['credentials']['access_token']=='secret-sentinel-renewed-'+str(n)
p=pathlib.Path(sys.argv[1]); p.write_text(str(n))
if r['config']['credentials']['access_token']=='secret-sentinel-static':
 assert set(r['config'])=={'credentials','settings','compact_threshold','request_timeout_seconds'}
else:
 assert set(r['config'])=={'credentials','credential_source','settings','compact_threshold','request_timeout_seconds'}
 assert r['config']['credential_source']['account_id']=='selected-account'
assert r['config']['request_timeout_seconds']==0
assert r['config']['compact_threshold']==100000
h=r['input']['context']
if n==1:
 assert not any(e['type']=='tool_result' for e in h)
 call=dict(id='one',name='exec',arguments=dict(command='echo ran >> tool-runs',cwd=sys.argv[2],max_output_bytes=1024))
 text=''; calls=[call]
 output=[dict(type='function_call',id='wire-one',call_id='one',name='exec',arguments=json.dumps(call['arguments']),status='completed')]
else:
 assert n==2
 results=[e for e in h if e['type']=='tool_result']
 assert len(results)==1 and results[0]['id']=='one'
 assert results[0]['output']['output']['command_success']
 text='finished'; calls=[]
 output=[dict(type='message',id='msg',status='completed',role='assistant',content=[dict(type='output_text',text=text,annotations=[])])]
result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation=dict(version=1,provider='openai_responses',output=output)))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#;
struct Fixture {
    dir: TempDir,
    request: Value,
}
impl Fixture {
    fn new(mode: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("auth.py"), AUTH).unwrap();
        fs::write(dir.path().join("turn.py"), PROVIDER).unwrap();
        let request = json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},
        "config":{
            "credentials":{"type":"auth","source":{"directory":dir.path(),"account_id":"selected-account","endpoint":{"command":"/usr/bin/python3","args":[dir.path().join("auth.py"),dir.path().join("auth-count"),mode]}}},
            "settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"python3","args":[dir.path().join("turn.py"),dir.path().join("turn-count"),dir.path()]},
            "execute_endpoint":{"command":support::binary("execute/target/debug/mrc-execute"),"args":["invoke"]},
            "tool_binaries":[support::binary("tools/exec/target/debug/mrc-tool-exec")],"max_turns":3
        }});
        Self { dir, request }
    }
    fn spawn(&self) -> std::process::Child {
        let mut child = Command::new(RUN)
            .arg("invoke")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{}\n", self.request).as_bytes())
            .unwrap();
        child
    }
    fn run(&self) -> Output {
        self.spawn().wait_with_output().unwrap()
    }
    fn count(&self, name: &str) -> String {
        fs::read_to_string(self.dir.path().join(name)).unwrap()
    }
}
fn no_secrets(out: &Output) {
    assert!(!String::from_utf8_lossy(&out.stdout).contains("secret-sentinel"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("secret-sentinel"));
}
fn error(out: &Output) -> Value {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|v| v["disposition"] == "terminal").last()
        .unwrap()
}
#[test]
fn each_turn_resolves_the_fixed_account_and_does_not_repeat_tools() {
    let f = Fixture::new("rotate");
    let out = f.run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let product: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(product["result"]["result_complete"], true);
    assert_eq!(product["result"]["turns"], 2);
    assert_eq!(product["result"]["tool_calls_completed"], 1);
    assert_eq!(f.count("auth-count"), "2");
    assert_eq!(f.count("turn-count"), "2");
    assert_eq!(f.count("tool-runs"), "ran\n");
    no_secrets(&out);
}
#[test]
fn auth_failure_between_turns_preserves_progress_without_using_stale_credentials() {
    let f = Fixture::new("fail_second");
    let out = f.run();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(error(&out)["code"], "auth_failed");
    let product: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(product["result"]["turns"], 1);
    assert_eq!(product["result"]["tool_calls_completed"], 1);
    assert_eq!(product["result"]["result_complete"], false);
    assert_eq!(f.count("turn-count"), "1");
    assert_eq!(f.count("auth-count"), "2");
    assert_eq!(f.count("tool-runs"), "ran\n");
    no_secrets(&out);
}
#[test]
fn invalid_auth_responses_never_reach_turn_or_leak_credentials() {
    for mode in [
        "wrong_account",
        "wrong_trace",
        "expired",
        "malformed",
        "unstructured",
        "contradictory",
        "two_products",
    ] {
        let f = Fixture::new(mode);
        let out = f.run();
        assert_eq!(out.status.code(), Some(1), "{mode}");
        assert_eq!(
            error(&out)["code"],
            if mode == "expired" {
                "auth_failed"
            } else {
                "auth_protocol_invalid"
            },
            "{mode}"
        );
        assert!(!f.dir.path().join("turn-count").exists(), "{mode}");
        assert!(!f.dir.path().join("tool-runs").exists(), "{mode}");
        no_secrets(&out);
    }
}
#[test]
fn cancellation_during_auth_stops_before_issuing_a_model_turn() {
    let f = Fixture::new("wait");
    let child = f.spawn();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f.dir.path().join("auth-count").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(error(&out)["code"], "cancelled");
    assert_eq!(error(&out)["settlement"], "uncertain");
    assert!(!f.dir.path().join("turn-count").exists());
    no_secrets(&out);
}
#[test]
fn invalid_credential_source_is_rejected_before_auth_effects() {
    for account in ["", "wrong\naccount", &"x".repeat(257)] {
        let mut f = Fixture::new("rotate");
        f.request["config"]["credentials"]["source"]["account_id"] = json!(account);
        let out = f.run();
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(error(&out)["code"], "input_invalid");
        assert!(!f.dir.path().join("auth-count").exists());
        no_secrets(&out);
    }
}
#[test]
fn explicit_snapshot_never_acquires_auth() {
    let mut f = Fixture::new("rotate");
    f.request["config"]["credentials"] =
        json!({"type":"snapshot","access_token":"secret-sentinel-static","expires_at":9999999999u64});
    fs::write(
        f.dir.path().join("turn.py"),
        PROVIDER.replace(
            "'secret-sentinel-renewed-'+str(n)",
            "'secret-sentinel-static'",
        ),
    )
    .unwrap();
    let out = f.run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!f.dir.path().join("auth-count").exists());
    assert_eq!(f.count("turn-count"), "2");
    no_secrets(&out);
}

#[test]
fn auth_cancellation_limits_and_uncertainty_are_preserved() {
    for (mode, code, outcome) in [
        ("cancelled", "cancelled", "cancelled"),
        ("limited", "auth_limit", "limit"),
        ("uncertain", "auth_failed", "failed"),
    ] {
        let f = Fixture::new(mode);
        let out = f.run();
        assert_eq!(out.status.code(), Some(if mode=="cancelled" {0}else{1}));
        if mode=="cancelled" {let reports:Vec<Value>=String::from_utf8_lossy(&out.stderr).lines().map(|line|serde_json::from_str(line).unwrap()).collect();assert_eq!(reports.len(),1);assert_eq!(reports[0]["disposition"],"observation");assert_eq!(reports[0]["code"],"cancelled");assert_eq!(reports[0]["dependencies"].as_array().unwrap().len(),1);assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["result_complete"],false);}
        else {
            let record = error(&out);
            assert_eq!(record["code"], code);
            assert_eq!(record["causes"].as_array().unwrap().len(),1);assert_eq!(record["dependencies"].as_array().unwrap().len(),1);
            assert_eq!(record["outcome"], outcome);
            assert_eq!(record["settlement"] == "uncertain", mode == "uncertain");
            let report: protocol::report::Report = serde_json::from_value(record.clone()).unwrap();
            let live=mrc_reporting::projection(&report);
            assert_eq!(live["report_id"], record["report_id"]);
            assert_eq!(live["settlement"] == "uncertain", mode == "uncertain");
            if mode == "uncertain" { assert!(live["message"].as_str().unwrap().contains("Authentication could not complete")); }
            assert!(live.get("facts").is_none());
            assert!(live.get("causes").is_none());
        }
        assert!(!f.dir.path().join("turn-count").exists());
        no_secrets(&out);
    }
}

#[test]
fn client_carry_forward_preserves_readable_context_across_real_runs(){
    let mut f=Fixture::new("unused");
    fs::write(f.dir.path().join("turn.py"),r#"
import json,sys
r=json.loads(sys.stdin.readline()); history=r['input']['context']
users=[e['message']['content'] for e in history if e['type']=='message' and e['message']['role']=='user']
assert users in (['hello'],['hello','second'])
if users[-1]=='second':
 assert 'opaque-fixture' not in json.dumps(history)
 assert any(item.get('type')=='message' and item['content'][0]['text']=='answer hello' for e in history if e['type']=='continuation' for item in e['continuation']['output'])
text='answer '+users[-1]
output=[dict(type='reasoning',id='r1',encrypted_content='opaque-fixture',summary=[]),dict(type='message',id='m1',status='completed',role='assistant',content=[dict(type='output_text',text=text,annotations=[])])]
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text=text,calls=[],continuation=dict(version=1,provider='openai_responses',output=output))))))
"#).unwrap();
    f.request["config"]["credentials"]=json!({"type":"snapshot","access_token":"synthetic","expires_at":4102444800u64});
    f.request["config"]["tool_binaries"]=json!([]);
    f.request["config"]["return_context"]=json!(true);
    let first=f.run();assert!(first.status.success(),"{}",String::from_utf8_lossy(&first.stderr));
    let first:Value=serde_json::from_slice(&first.stdout).unwrap();
    let carry=first["result"]["carry_forward"].clone();
    assert_eq!(carry["complete"],true);
    assert!(!carry.to_string().contains("opaque-fixture"));
    assert!(first["result"].get("history").is_none());
    assert!(first["result"].get("evidence").is_none());
    assert!(carry["history"].as_array().unwrap().iter().any(|e|e["type"]=="continuation"));
    f.request["input"]["history"]=carry["history"].clone();
    f.request["input"]["items"]=json!([{"type":"message","message":{"role":"user","content":"second"}}]);
    let second=f.run();assert!(second.status.success(),"{}",String::from_utf8_lossy(&second.stderr));
    let second:Value=serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second["result"]["texts"],json!(["answer second"]));
    let history=second["result"]["carry_forward"]["history"].as_array().unwrap();
    assert_eq!(&history[..carry["history"].as_array().unwrap().len()],carry["history"].as_array().unwrap());
    assert!(!f.dir.path().join("auth-count").exists());
    // An unsuccessful new invocation cannot produce a resumable value.
    fs::write(f.dir.path().join("turn.py"),"raise SystemExit(1)\n").unwrap();
    let failed=f.run();assert!(!failed.status.success());
    let failed:Value=serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(failed["result"]["result_complete"],false);
    assert!(failed["result"].get("carry_forward").is_none());
}
