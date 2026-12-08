mod support;
use support::*;
use serde_json::{json, Value};
const TRACE: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
fn fixture(d: &Directory, mutation: &str) -> Value {
    let script = d.script("trace.py", &format!(r#"
import json, sys, time
r = json.loads(sys.stdin.readline())
with open({:?}, 'a') as f: f.write(json.dumps(r)+'\n')
result = {{'understanding':None}}
if r['operation']=='document_get':
    result = {{'document':{{'document_id':'policy','revision':1,'title':'policy','content':'governing','created_at':'now'}}}}
if r['operation']=='history_read':
    result = {{'scope_id':'scope','entries':[],'through_ordinal':0,'next_after_ordinal':None}}
reply = {{'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':result}}
{mutation}
print(json.dumps(reply))
"#, d.0.join("calls.jsonl")));
    source("/usr/bin/python3", vec![script.to_str().unwrap().into()], &d.0.join("unopened.sqlite"))
}
#[test]
fn source_calls_and_product_share_trace() {
    let d = Directory::new();
    let mut r = request(&fixture(&d, ""));
    r["input"]["policies"] = json!([{"document_id":"policy","revision":1}]);
    let output = context(&r);
    assert_eq!(output["trace_id"], TRACE);
    assert!(output.get("result").is_some(), "{output}");
    let calls = std::fs::read_to_string(d.0.join("calls.jsonl")).unwrap();
    let calls: Vec<Value> = calls.lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(calls.iter().map(|v| v["operation"].as_str().unwrap()).collect::<Vec<_>>(), ["document_get", "current", "history_read"]);
    assert!(calls.iter().all(|v| v["trace_id"] == TRACE));
}
#[test]
fn wrong_trace_product_and_error_never_supply_context_or_confirm_cancellation() {
    for mutation in [format!("reply['trace_id']='{OTHER}'"), format!(r#"
record = {{'protocol':'mrc-message','version':2,'record':'report','report_id':str(__import__('uuid').uuid4()),'instance_id':str(__import__('uuid').uuid4()),'component_version':'test','facts_version':1,'facts':dict(),'disposition':'terminal','trace_id':'{OTHER}','timestamp_ms':int(time.time()*1000),'component':'mrc-understanding','request_id':r['request_id'],'level':'error','code':'cancelled','message':'stopped','outcome':'cancelled'}}
print(json.dumps(record), file=sys.stderr)
sys.exit(1)
"#)] {
        let d = Directory::new();
        let output = context(&request(&fixture(&d, &mutation)));
        assert_eq!(output["code"], "source_protocol_invalid");
        assert_eq!(output["trace_id"], TRACE);
        assert_eq!(output["outcome"], "failed");
        assert!(output["timestamp_ms"].as_i64().unwrap() > 0);
        assert!(output.get("result").is_none());
    }
}
#[test]
fn invalid_trace_rejects_before_source_effects_valid_trace_survives_bad_operation() {
    for trace in [None, Some("bad"), Some(TRACE)] {
        let d = Directory::new();
        let mut r = request(&fixture(&d, ""));
        match trace { None => { r.as_object_mut().unwrap().remove("trace_id"); }, Some(v) => r["trace_id"] = json!(v) }
        if trace == Some(TRACE) { r["operation"] = json!("bad"); }
        let output = context(&r);
        assert_eq!(output["outcome"], "rejected");
        assert!(output["timestamp_ms"].as_i64().unwrap() > 0);
        assert!(output.get("trace_id").is_none());
        assert!(!d.0.join("calls.jsonl").exists());
        assert!(!d.0.join("unopened.sqlite").exists());
    }
}

#[test]
fn context_statistics_use_selected_output_without_changing_product() {
    use std::{io::Read,os::unix::net::UnixListener,time::{Duration,Instant}};
    let d=Directory::new();let path=d.0.join("stats.sock");let listener=UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut r=request(&fixture(&d,""));
    r["input"]["policies"]=json!([{"document_id":"policy","revision":1}]);
    r["output_targets"]=json!([{"id":"cli.stats","socket_path":path,"select":{"kinds":["data"],"components":["mrc-context"],"surfaces":["context.stats"]}}]);
    let product=context(&r);assert!(product.get("result").is_some(),"{product}");
    let deadline=Instant::now()+Duration::from_secs(3);
    let (mut connection,_)=loop {match listener.accept() {
        Ok(connection)=>break connection,
        Err(e) if e.kind()==std::io::ErrorKind::WouldBlock && Instant::now()<deadline=>std::thread::sleep(Duration::from_millis(10)),
        Err(e)=>panic!("statistics not delivered: {e}"),
    }};
    connection.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut bytes=Vec::new();connection.read_to_end(&mut bytes).unwrap();
    let record:mrc_discovery_protocol::output::Record=mrc_discovery_protocol::codec::decode(&bytes,65536).unwrap();
    assert_eq!(record.trace_id.to_string(),TRACE);assert_eq!(record.surface,"context.stats");
    let stats=&record.values[""];
    assert_eq!(stats["total_bytes"],product["result"]["budget"]["used"]);
    assert_eq!(stats["consolidation"]["items"],0);assert_eq!(stats["history"]["items"],0);
    assert_eq!(stats["instructions"]["policy_count"],1);
    assert!(!stats.to_string().contains("governing"));
}
