use mrc_discovery_protocol as error_test_wire;
#[path="../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
mod support;
use support::*;
use serde_json::{Value, json};
use std::{io::Write, process::{Command, Stdio}, time::{Duration, Instant}};

fn fixture(directory: &Directory, body: &str) -> Value {
    let path = directory.script("reply.py", &format!(r#"
import json, sys, os, time, signal
r = json.loads(sys.stdin.readline())
reply = {{'trace_id':r['trace_id'],'protocol':r['protocol'],'version':1,'request_id':r['request_id'],'result':{{'scope_id':'scope','entries':[],'through_ordinal':0,'next_after_ordinal':None,'projection':r['input'].get('projection','full')}}}}
{body}
"#));
    source("/usr/bin/python3", vec![path.to_str().unwrap().into()], &directory.0.join("not-opened.db"))
}
fn rejects(body: &str, expected: &str) {
    let directory = Directory::new();
    let response = context(&request(&fixture(&directory, body)));
    assert_eq!(response["code"], expected);
    assert!(response.get("result").is_none());
    assert!(!serde_json::to_string(&response).unwrap().contains("private"));
}

#[test]
fn validates_delivery_envelope_and_current_payload_not_exit_alone() {
    for body in [
        "print('not-json')",
        "print(json.dumps(reply)); print(json.dumps(reply))",
        "sys.stdout.write(json.dumps(reply))",
        "reply['protocol']='wrong'; print(json.dumps(reply))",
        "reply['version']=1.0; print(json.dumps(reply))",
        "reply['status']='unknown'; print(json.dumps(reply))",
        "reply['request_id']='wrong'; print(json.dumps(reply))",
        "reply['extra']='private'; print(json.dumps(reply))",
        "reply['error']={'code':'database_error','message':'private'}; print(json.dumps(reply))",
        "reply['result']={}; print(json.dumps(reply))",
        "reply['result']['entries']={}; print(json.dumps(reply))",
        "reply['warnings']=[]; print(json.dumps(reply))",
        "print('{\"protocol\":\"mrc-component\",\"protocol\":\"mrc-component\"}')",
    ] { rejects(body, "source_protocol_invalid"); }
    rejects("print(json.dumps(reply)); sys.exit(1)", "source_protocol_invalid");
    for (outcome,code,expected,uncertain) in [("failed","not_found","source_failed",false), ("limit","response_limit","source_limit",false), ("failed","transaction_unconfirmed","source_failed",true)] {
        let body = format!("record={{'trace_id':r['trace_id'],'timestamp_ms':int(time.time()*1000),'protocol':'mrc-message','version':2,'record':'report','report_id':str(__import__('uuid').uuid4()),'instance_id':str(__import__('uuid').uuid4()),'component_version':'test','facts_version':1,'facts':dict(),'disposition':'terminal','component':'mrc-state','level':'error','code':'{code}','message':'safe failure','outcome':'{outcome}','request_id':r['request_id']}}; " );
        let body = format!("{body}{}print(json.dumps(record),file=sys.stderr); sys.exit(1)", if uncertain {"record['settlement']='uncertain'; "} else {""});
        rejects(&body, expected);
        if uncertain { let directory=Directory::new(); assert_eq!(context(&request(&fixture(&directory,&body)))["settlement"], "uncertain"); }
    }

}

#[test]
fn functional_output_limits_and_unstructured_stderr_are_distinct() {
    // Set an explicit bound for State. The old 16 MiB assumption was specific to a different source.
    let large=Directory::new();
    let mut excessive=request(&fixture(&large, "sys.stdout.write('x'*65538); sys.stdout.flush()"));
    excessive["config"]["max_source_bytes"]=json!(65536);
    assert_eq!(context(&excessive)["code"],"source_limit");
    rejects("sys.stderr.write('private' * 10000); sys.stderr.flush(); print(json.dumps(reply))", "source_protocol_invalid");
    let directory = Directory::new();
    let source = fixture(&directory, r#"
if r['operation']=='history_read':
    reply['result']={'scope_id':'scope','entries':[],'through_ordinal':0,'next_after_ordinal':None,'projection':r['input'].get('projection','full')}
print(json.dumps(reply))
"#);
    let mut r = request(&source);
    r["config"]["max_source_bytes"] = json!(100); // The State page exceeds this limit.
    assert_eq!(context(&r)["code"], "source_limit");
    r["config"]["max_source_bytes"] = json!(2000);
    let response = context(&r);
    assert!(response.get("result").is_some());
    assert_eq!(response["result"]["sources"]["history"]["complete"], true);
}

#[test]
fn fixed_history_requires_contiguous_ordinals_advancing_cursor_and_unchanged_upper() {
    for case in ["wrong_scope","missing_ordinal","stuck","changed_upper","false_complete"] {
        let directory = Directory::new();
        let source = fixture(&directory, &format!(r#"
if r['operation']=='history_read':
    case = '{case}'
    after=r['input']['after_ordinal']
    entry={{'id':'i'+str(after+1),'scope_id':'scope','ordinal':after+1,'actor':{{'kind':'user'}},'input':None,'execution':None,'lifecycle':'settled','outcome':'completed','conversation':[{{'kind':'reasoning','content':{{'private':'readable only'}}}}],'response':None,'evidence':[],'legacy':None,'created_at':'now','finalized_at':'now'}}
    through = 2
    next_cursor = after+1 if after==0 else None
    if case=='wrong_scope': entry['scope_id']='other'
    if case=='missing_ordinal': entry['ordinal']=2
    if case=='stuck': next_cursor=after
    if case=='changed_upper' and after==1: through=3
    if case=='false_complete': next_cursor=None
    reply['result']={{'scope_id':'scope','entries':[entry],'through_ordinal':through,'next_after_ordinal':next_cursor}}
print(json.dumps(reply))
"#));
        let mut request = request(&source); request["config"]["history_page_size"] = json!(1);
        let response = context(&request);
        assert_eq!(response["code"], "history_invalid", "{case}");
    }
}

#[test]
fn policies_are_queried_in_order_and_pinned_payload_identity_is_checked() {
    let directory = Directory::new();
    let log = directory.0.join("policies.jsonl");
    let source = fixture(&directory, &format!(r#"
if r['operation']=='document_get':
    with open({:?},'a') as f: f.write(json.dumps(r['input'])+'\n')
    reply['result']={{'document':{{'document_id':r['input']['document_id'],'revision':r['input']['revision'],'title':'title','content':'private','created_at':'now'}}}}
elif r['operation']=='history_read':
    reply['result']={{'scope_id':'scope','entries':[],'through_ordinal':0,'next_after_ordinal':None}}
print(json.dumps(reply))
"#, log.to_str().unwrap()));
    let mut request = request(&source);
    request["input"]["policies"] = json!([{"document_id":"b","revision":2},{"document_id":"a","revision":1},{"document_id":"b","revision":2}]);
    let response = context(&request); assert!(response.get("result").is_some());
    let inputs: Vec<Value> = std::fs::read_to_string(log).unwrap().lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(json!(inputs), request["input"]["policies"]);
    let wrong = fixture(&directory, "reply['result']={'document':{'document_id':'different','revision':1,'title':'title','content':'private','created_at':'now'}}; print(json.dumps(reply))");
    request["config"]["policy"] = wrong;
    assert_eq!(context(&request)["code"], "source_protocol_invalid");
}

fn wait_bounded(mut child: std::process::Child) -> std::process::Output {
    let deadline = Instant::now() + Duration::from_secs(7);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline { child.kill().unwrap(); panic!("owned exchange did not stop"); }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}
#[test]
fn timeout_and_signals_stop_and_reap_owned_dependencies() {
    for mode in ["timeout","build_timeout","SIGINT","SIGTERM"] {
        let directory = Directory::new(); let pidfile = directory.0.join("child.pid");
        let source = fixture(&directory, &format!(r#"
signal.signal(signal.SIGTERM, signal.SIG_IGN)
pid_path = {:?}
with open(pid_path+'.tmp','w') as f: f.write(str(os.getpid()))
os.replace(pid_path+'.tmp',pid_path) # Publish readiness only after complete PID delivery.
while True: time.sleep(1)
"#, pidfile.to_str().unwrap()));
        let mut request = request(&source);
        request["config"]["source_timeout_seconds"] = json!(0);
        request["config"]["build_timeout_seconds"] = json!(0);
        if mode == "timeout" { request["config"]["source_timeout_seconds"] = json!(1); }
        if mode == "build_timeout" { request["config"]["build_timeout_seconds"] = json!(1); }
        let mut child = Command::new(CONTEXT).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut bytes = serde_json::to_vec(&request).unwrap(); bytes.push(b'\n');
        child.stdin.take().unwrap().write_all(&bytes).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !pidfile.exists() {
            assert!(Instant::now() < deadline); std::thread::sleep(Duration::from_millis(10));
        }
        let pid: i32 = std::fs::read_to_string(pidfile).unwrap().parse().unwrap();
        if mode.starts_with("SIG") { assert_eq!(unsafe { libc::kill(child.id() as i32,
            if mode == "SIGINT" { libc::SIGINT } else { libc::SIGTERM }) }, 0); }
        let output = wait_bounded(child); assert_eq!(output.status.code(),Some(1)); assert!(output.stdout.is_empty());
        let response: Value = error_test::terminal(&output.stderr).unwrap();
        assert_eq!(response["outcome"], if mode.starts_with("SIG") { "cancelled" } else { "limit" });
        if !mode.starts_with("SIG") { assert_eq!(response["code"], if mode == "timeout" { "source_timeout" } else { "build_timeout" }); }
        assert!(response.get("settlement").is_none());
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    }
}

#[test]
fn cancellation_settles_owned_descendants_without_signalling_an_unrelated_process() {
    let directory = Directory::new(); let pidfile = directory.0.join("descendant.pid");
    let source = fixture(&directory, &format!(r#"
import subprocess
child=subprocess.Popen(['/usr/bin/python3','-c','import time; time.sleep(60)'])
def stop(*args):
    child.wait(timeout=1)
    sys.exit(0)
signal.signal(signal.SIGTERM,stop)
with open({:?},'w') as f: f.write(str(child.pid))
while True: time.sleep(1)
"#, pidfile.to_str().unwrap()));
    let mut unrelated = Command::new("/usr/bin/python3").args(["-c","import time; time.sleep(60)"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let mut child = Command::new(CONTEXT).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut bytes = serde_json::to_vec(&request(&source)).unwrap(); bytes.push(b'\n');
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !pidfile.exists() {
        assert!(Instant::now() < deadline); std::thread::sleep(Duration::from_millis(10));
    }
    let descendant: i32 = std::fs::read_to_string(pidfile).unwrap().parse().unwrap();
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    let output = wait_bounded(child);
    let unrelated_alive = unrelated.try_wait().unwrap().is_none();
    unrelated.kill().unwrap(); unrelated.wait().unwrap();
    assert!(unrelated_alive); assert_eq!(output.status.code(),Some(1)); assert!(output.stdout.is_empty());
    let response: Value = error_test::terminal(&output.stderr).unwrap(); assert_eq!(response["outcome"], "cancelled");
    assert_eq!(unsafe { libc::kill(descendant, 0) }, -1);
    assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
}

#[test]
fn prepared_budget_and_full_output_bound_are_separate_and_never_truncate() {
    let directory = Directory::new();
    let source = fixture(&directory, r#"
if r['operation']=='history_read':
    entries=[{'id':'x'*245+str(n),'scope_id':'scope','ordinal':n,'actor':{'kind':'user'},'input':None,'execution':None,
        'lifecycle':'settled','outcome':'completed','conversation':[{'kind':'message','role':'user','content':''}],
        'response':None,'evidence':[],'legacy':None,'created_at':'now','finalized_at':'now'} for n in range(1,31)]
    reply['result']={'scope_id':'scope','entries':entries,'through_ordinal':30,'next_after_ordinal':None}
print(json.dumps(reply))
"#);
    let mut r=request(&source);
    r["input"]["prompt"]=json!("x".repeat(16*1024*1024-4000));
    r["config"]["budget_bytes"]=json!(16*1024*1024);
    assert!(serde_json::to_vec(&r).unwrap().len() < 16*1024*1024);
    let socket=directory.0.join("observer.sock");
    let listener=std::os::unix::net::UnixListener::bind(&socket).unwrap();
    select_output(&mut r,"observation",&(socket),&["diagnostic"]);
    let response=context(&r);
    assert_eq!(response["outcome"],"limit"); assert_eq!(response["code"],"response_limit");
    assert!(response.get("result").is_none());
    let (mut observed,_)=listener.accept().unwrap();
    observed.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut observations=String::new();
    std::io::Read::read_to_string(&mut observed,&mut observations).unwrap();
    let settled=observations.lines().map(|line|serde_json::from_str::<Value>(line).unwrap())
        .find(|record|record["values"][""]["event"]=="settled")
        .expect("settled diagnostic must be delivered");
    assert_eq!(settled["values"][""]["status"],"limit");
    assert_eq!(settled["values"][""]["code"],"response_limit");
    r["output_targets"].as_array_mut().unwrap().retain(|t|t["id"]!="observation");
    r["config"]["budget_bytes"]=json!(1);
    let response=context(&r);
    assert_eq!(response["outcome"],"limit"); assert_eq!(response["code"],"budget_exceeded");
    assert!(response.get("result").is_none());
}

#[test]
fn common_source_error_shape_uses_wire_validation_and_keeps_uncertainty() {
    let prefix = "record={'trace_id':r['trace_id'],'timestamp_ms':int(time.time()*1000),'protocol':'mrc-message','version':2,'record':'report','report_id':str(__import__('uuid').uuid4()),'instance_id':str(__import__('uuid').uuid4()),'component_version':'test','facts_version':1,'facts':dict(),'disposition':'terminal','component':'mrc-state','level':'error','code':'database_error','message':'safe','outcome':'failed','request_id':r['request_id']}; ";
    for mutation in [
        "record['version']=3; ",
        "record['code']='invalid code'; ",
        "record['message']=''; ",
        "record['details']=None; ",
        "record['operation']=[]; ",
        "record['level']='warning'; ",
        "record['outcome']='cancelled'; record['settlement']='uncertain'; ",
    ] {
        let directory = Directory::new();
        let body = format!("{prefix}{mutation}print(json.dumps(record),file=sys.stderr); sys.exit(1)");
        let response = context(&request(&fixture(&directory,&body)));
        assert_eq!(response["code"],"source_protocol_invalid", "{mutation}");
        assert!(response.get("settlement").is_none()); // Local child/group settlement is confirmed; malformed reporting alone does not imply unknown effects.
    }
    rejects(&format!("{prefix}record['operation']='current'; print(json.dumps(record),file=sys.stderr); sys.exit(1)"), "source_failed");
    rejects(&format!("{prefix}record['request_id']='wrong'; print(json.dumps(record),file=sys.stderr); sys.exit(1)"), "source_protocol_invalid");
    rejects(&format!("{prefix}record['details']={{'unexpected':'private'}}; print(json.dumps(record),file=sys.stderr); sys.exit(1)"), "source_protocol_invalid");
    rejects(&format!("{prefix}print(json.dumps(record),file=sys.stderr); sys.exit(0)"), "source_protocol_invalid");
    rejects(&format!("{prefix}raw=json.dumps(record)[:-1]+', \"details\":{{\"x\":1,\"x\":2}}}}'; print(raw,file=sys.stderr); sys.exit(1)"), "source_protocol_invalid");
}

#[test]
fn unlimited_and_omitted_deadlines_allow_slow_sources() {
    let directory = Directory::new();
    let source = fixture(&directory, "time.sleep(1.2)\nif r['operation']=='history_read': reply['result']={'scope_id':'scope','entries':[],'through_ordinal':0,'next_after_ordinal':None,'projection':r['input'].get('projection','full')}\nprint(json.dumps(reply))");
    for omitted in [false, true] {
        let mut request = request(&source);
        for field in ["source_timeout_seconds", "build_timeout_seconds"] {
            if omitted { request["config"].as_object_mut().unwrap().remove(field); }
            else { request["config"][field] = json!(0); }
        }
        let result = context(&request);
        assert!(result.get("result").is_some(), "{result}");
    }
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}
