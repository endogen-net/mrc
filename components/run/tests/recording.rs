//! Local public-executable composition: synthetic Turn, built State/Execute/tool/Artifact.
use serde_json::{Value,json};
use std::{fs,io::Write,path::{Path,PathBuf},process::{Command,Stdio}};
mod support;
fn root()->PathBuf {support::root().to_owned()}
fn state(db:&Path,op:&str,input:Value)->Value {
    let mut child=Command::new(support::binary("state/target/debug/mrc-state")).env_remove("MRC_ERROR_SOCKET").env_remove("MRC_ERROR_UPSTREAM").arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("build State independently first");
    writeln!(child.stdin.take().unwrap(),"{}",json!({"trace_id":"12345678-1234-4234-8234-123456789abc","protocol":"mrc-component","version":1,"operation":op,"input":input,"config":{"database_path":db}})).unwrap();
    let out=child.wait_with_output().unwrap();assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));serde_json::from_slice(&out.stdout).unwrap()
}
const TURN:&str=r#"import json,sys,subprocess,shlex
r=json.loads(sys.stdin.buffer.readline());db,state,checker,scenario=sys.argv[1:]
assert r['trace_id']=='12345678-1234-4234-8234-123456789abc'
def query():
 q=dict(trace_id='12345678-1234-4234-8234-123456789abc',protocol='mrc-component',version=1,operation='history_read',input=dict(scope_id='scope',after_ordinal=0,limit=10),config=dict(database_path=db))
 p=subprocess.run([state,'invoke'],input=json.dumps(q)+'\n',text=True,capture_output=True);assert p.returncode==0,p.stderr
 rows=json.loads(p.stdout)['result']['entries'];assert len(rows)==1
 return rows[0]
row=query();assert row['lifecycle']=='pending'
assert row['input']==[dict(type='message',message=dict(role='user',content='new-prompt'))]
assert any(e['kind']=='message' and e['content']=='new-prompt' for e in row['conversation'])
assert 'original-history' not in json.dumps(row) and 'policy-instructions' not in json.dumps(row)
assert 'credential-sentinel' not in json.dumps(row) and 'diagnostic-sentinel' not in json.dumps(row)
pass # No arbitrary diagnostics on the machine error stream.
results=[v for v in r['input']['context'] if v['type']=='tool_result']
if results or scenario=='plain':
 if results:assert [v['id'] for v in results]==['one','two']
 if scenario=='malformed':print('{broken');sys.exit(0)
 text='done';calls=[];continuation={'opaque':'final'}
else:
 text='';calls=[]
 for n,id in enumerate(['one','two']):
  cmd='python3 '+shlex.quote(checker)+' '+shlex.quote(state)+' '+shlex.quote(db)+' '+str(n)
  if scenario=='remove' and n==0:cmd+='; mv '+shlex.quote(db)+' '+shlex.quote(db+'.hidden')
  calls.append(dict(id=id,name='exec',arguments=dict(command=cmd,cwd=__import__('os').path.dirname(db),timeout_seconds=10,max_output_bytes=4096)))
 continuation={'opaque':'first','collected_reasoning':{'summary':'actual fixture reasoning','encrypted':'opaque-reasoning'}}
print(json.dumps(dict(trace_id=r['trace_id'],protocol='mrc-component',version=1,request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation=continuation)))))
"#;
const CHECK:&str=r#"import json,sys,subprocess,pathlib
state,db,n=sys.argv[1:];n=int(n)
q=dict(trace_id='12345678-1234-4234-8234-123456789abc',protocol='mrc-component',version=1,operation='history_read',input=dict(scope_id='scope',after_ordinal=0,limit=10),config=dict(database_path=db))
p=subprocess.run([state,'invoke'],input=json.dumps(q)+'\n',text=True,capture_output=True);assert p.returncode==0,p.stderr
row=json.loads(p.stdout)['result']['entries'][0];assert row['lifecycle']=='pending'
c=row['conversation'];assert any(v['source']=='turn' and len(v['data'].get('product',{}).get('result',{}).get('turn',{}).get('calls',[]))==2 for v in row['evidence'])
assert len([v for v in c if v['kind']=='tool_result'])==n
assert any(v['kind']=='continuation' and v['data']['collected_reasoning']['encrypted']=='opaque-reasoning' for v in c)
if n>0:assert any(v['source']=='artifact' for v in row['evidence'])
with open(db+'.effects','a') as f:f.write(str(n)+'\n')
print('result-'+str(n))
"#;
fn fixture(scenario:&str)->(tempfile::TempDir,Value) {
    let dir=tempfile::tempdir().unwrap();let db=dir.path().join("state.sqlite");state(&db,"database_init",json!({}));
    let proxy=dir.path().join("state-proxy.py");
    fs::write(&proxy,r#"import json,sys,subprocess
r=json.loads(sys.stdin.buffer.readline())
assert r['trace_id']=='12345678-1234-4234-8234-123456789abc'
with open(sys.argv[2],'a') as log:log.write(json.dumps(dict(operation=r['operation'],request_id=r['request_id'],trace_id=r['trace_id']))+'\n')
p=subprocess.run([sys.argv[1],'invoke'],input=json.dumps(r)+'\n',text=True,capture_output=True)
sys.stdout.write(p.stdout);sys.stderr.write(p.stderr);sys.exit(p.returncode)
"#).unwrap();
    let turn=dir.path().join("turn.py");let checker=dir.path().join("check.py");fs::write(&turn,TURN).unwrap();fs::write(&checker,CHECK).unwrap();
    let r=json!({"trace_id":"12345678-1234-4234-8234-123456789abc","protocol":"mrc-component","version":1,"operation":"run","request_id":"recorded-run",
        "input":{"history":[{"type":"message","message":{"role":"user","content":"original-history"}}],"items":[{"type":"message","message":{"role":"user","content":"new-prompt"}}]},
        "config":{"include_evidence":true,"credentials":{"type":"snapshot","access_token":"credential-sentinel","expires_at":9999999999u64},"settings":{"model":"fixture","instructions":"policy-instructions","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"python3","args":[turn,db,support::binary("state/target/debug/mrc-state"),checker,scenario]},
            "execute_endpoint":{"command":support::binary("execute/target/debug/mrc-execute"),"args":["invoke"]},
            "tool_binaries":if scenario=="plain" {vec![]}else{vec![support::binary("tools/exec/target/debug/mrc-tool-exec")]},
            "artifact":{"binary":support::binary("artifact/target/debug/mrc-artifact"),"store_root":dir.path().join("artifacts")},
            "recording":{"state_endpoint":{"command":"/usr/bin/python3","args":[proxy,support::binary("state/target/debug/mrc-state"),dir.path().join("state-calls.jsonl")]},"database_path":db,"scope":{"type":"scoped","scope_id":"scope","expected_history_head":0}},"max_turns":3}});
    (dir,r)
}
fn run(r:&Value)->(i32,Value,Vec<Value>) {
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-run")).env_remove("MRC_ERROR_SOCKET").env_remove("MRC_ERROR_UPSTREAM").arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{r}").unwrap();let out=child.wait_with_output().unwrap();
    let product=serde_json::from_slice(&out.stdout).unwrap_or_else(|e|panic!("{e}; stderr: {}",String::from_utf8_lossy(&out.stderr)));let records=String::from_utf8(out.stderr).unwrap().lines().map(|s|serde_json::from_str(s).unwrap()).collect();
    (out.status.code().unwrap(),product,records)
}
fn row(db:&Path)->Value {let rows=state(db,"history_read",json!({"scope_id":"scope","after_ordinal":0,"limit":10}));assert_eq!(rows["result"]["entries"].as_array().unwrap().len(),1);rows["result"]["entries"][0].clone()}
#[test]
fn receipts_precede_effects_and_retain_actual_reasoning_continuation_and_artifacts() {
    for scenario in ["normal","plain","malformed"] {
        let (dir,r)=fixture(scenario);let (exit,product,records)=run(&r);assert_eq!(exit,if scenario=="malformed" {1}else{0},"{records:?}");
        assert_eq!(product["trace_id"],r["trace_id"]);
        let state_calls=fs::read_to_string(dir.path().join("state-calls.jsonl")).unwrap();
        let calls:Vec<Value>=state_calls.lines().map(|line|serde_json::from_str(line).unwrap()).collect();
        assert!(calls.len()>=3);assert!(calls.iter().all(|call|call["trace_id"]==r["trace_id"]));
        let ids:std::collections::HashSet<_>=calls.iter().map(|call|call["request_id"].as_str().unwrap()).collect();assert_eq!(ids.len(),calls.len());
        let db=dir.path().join("state.sqlite");let row=row(&db);assert_eq!(row["lifecycle"],"settled");
        assert_eq!(row["execution"]["trace_id"],r["trace_id"]);
        let mut allocations=std::collections::HashSet::new();
        let mut artifact_calls=std::collections::HashSet::new();
        for change in row["evidence"].as_array().unwrap().iter().filter(|e|e["source"]=="artifact").map(|e|&e["data"]) {
            assert_eq!(change["format"],"turn_artifact_delta_v1");
            let index=change["artifact_index"].as_u64().unwrap();
            if change.get("location").is_some() {assert!(allocations.insert(index),"unchanged allocation repeated");}
            if let Some(calls)=change["calls"].as_array() {
                for call in calls {assert!(artifact_calls.insert((index,call["index"].as_u64().unwrap())),"unchanged call repeated");}
            }
        }
        for source in ["turn","execute"] {
            for evidence in row["evidence"].as_array().unwrap().iter().filter(|v|v["source"]==source && v["data"]["product_valid"]==true) {
                assert_eq!(evidence["data"]["product"]["trace_id"],r["trace_id"]);
            }
        }
        assert_eq!(row["outcome"],if scenario=="malformed" {"unknown"}else{"completed"});
        assert_eq!(product["result"]["recording"]["interaction_id"],row["id"]);assert_eq!(product["result"]["recording"]["settlement_confirmed"],true);
        let c=row["conversation"].as_array().unwrap();assert_eq!(c.iter().filter(|v|v["content"]=="new-prompt").count(),1);
        let retained=row.to_string();for excluded in ["original-history","policy-instructions","credential-sentinel","diagnostic-sentinel","request_base64","stderr_base64"] {assert!(!retained.contains(excluded));}
        if scenario=="plain" {assert!(!c.iter().any(|v|v["kind"]=="reasoning"||v["data"].get("collected_reasoning").is_some()));}
        else {
            assert_eq!(fs::read_to_string(db.with_file_name("state.sqlite.effects")).unwrap(),"0\n1\n");
            assert_eq!(c.iter().filter(|v|v["kind"]=="tool_result").count(),2);
            assert!(c.iter().any(|v|v["data"]["collected_reasoning"]["encrypted"]=="opaque-reasoning"));
            assert!(c.iter().filter(|v|v["kind"]=="tool_result").all(|v|v["result"]["reference"]["artifact_id"].is_string()));
        }
        if scenario=="malformed" {
            let e=row["evidence"].as_array().unwrap().iter().filter(|v|v["source"]=="turn").last().unwrap();assert_eq!(e["data"]["product_valid"],false);assert_eq!(e["data"]["stdout_bytes"],8);
            assert_eq!(c.iter().filter(|v|v["kind"]=="continuation").count(),1);
        }
    }
}
#[test]
fn required_receipt_failure_after_effect_stops_and_leaves_restart_visible_pending_history() {
    let (dir,r)=fixture("remove");let (exit,product,records)=run(&r);assert_eq!(exit,1,"{records:?}");assert_eq!(records.last().unwrap()["code"],"recording_failed");
    assert_eq!(product["result"]["tool_calls_completed"],1);assert_eq!(product["result"]["recording"]["failed"],true);
    assert_eq!(product["result"]["recording"]["unrecorded_conversation_count"],1);assert_eq!(product["result"]["recording"]["settlement_confirmed"],false);
    let db=dir.path().join("state.sqlite");fs::rename(dir.path().join("state.sqlite.hidden"),&db).unwrap();
    let row=row(&db);assert_eq!(row["lifecycle"],"pending");assert_eq!(fs::read_to_string(dir.path().join("state.sqlite.effects")).unwrap(),"0\n");
    assert_eq!(row["conversation"].as_array().unwrap().iter().filter(|v|v["kind"]=="tool_result").count(),0);
    assert!(row["evidence"].as_array().unwrap().iter().any(|v|v["source"]=="turn"&&v["data"]["product"]["result"]["turn"]["calls"].as_array().is_some_and(|v|v.len()==2)));
}
#[test]
fn interrupted_recording_is_uncertain_without_replay_and_malformed_reporting_stays_strict() {
    for (operation,diagnostic,expected) in [
        ("interaction_record","quiet","recording_failed"),
        ("interaction_append","quiet","recording_failed"),
        ("interaction_record","partial","recording_failed"),
        ("interaction_append","partial","recording_failed"),
        ("interaction_append","warning","recording_failed"),
        ("interaction_append","malformed","recording_protocol_invalid"),
        ("interaction_append","malformed_partial","recording_protocol_invalid"),
        ("interaction_append","wrong_trace","recording_protocol_invalid"),
        ("interaction_append","partial_eof","recording_protocol_invalid"),
    ] {
        let (dir,mut r)=fixture("plain");let proxy=dir.path().join("timeout.py");let calls=dir.path().join("timeout-calls.jsonl");
        let warning=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"observation","component":"mrc-state","level":"warning",
            "trace_id":r["trace_id"],"timestamp_ms":123,"code":"fixture_warning","message":"Fixture warning before interrupted recording"});
        fs::write(&proxy,r#"import json,sys,subprocess,time
line=sys.stdin.buffer.readline();r=json.loads(line)
with open(sys.argv[2],'a') as log:log.write(r['operation']+'\n')
p=subprocess.run([sys.argv[1],'invoke'],input=line,capture_output=True);assert p.returncode==0,p.stderr
if r['operation']==sys.argv[3]:
 mode=sys.argv[4];warning=json.loads(sys.argv[5]);warning['request_id']=r['request_id']
 if mode=='wrong_trace':warning['trace_id']='87654321-4321-4321-8321-123456789abc'
 frame=json.dumps(warning)
 if mode in ('malformed','malformed_partial'):print('malformed fixture reporting',file=sys.stderr,flush=True)
 if mode in ('warning','wrong_trace'):print(frame,file=sys.stderr,flush=True)
 if mode in ('partial','malformed_partial','partial_eof'):sys.stderr.write(frame[:len(frame)//2]);sys.stderr.flush()
 if mode=='partial_eof':sys.stdout.buffer.write(p.stdout);sys.exit(0)
 time.sleep(30)
sys.stdout.buffer.write(p.stdout);sys.stderr.buffer.write(p.stderr);sys.exit(p.returncode)
"#).unwrap();
        r["config"]["recording"]["timeout_seconds"]=json!(1);
        r["config"]["recording"]["state_endpoint"]=json!({"command":"/usr/bin/python3","args":[proxy,support::binary("state/target/debug/mrc-state"),calls,operation,diagnostic,warning.to_string()]});
        let (exit,product,records)=run(&r);assert_eq!(exit,1,"{records:?}");
        let terminal=records.last().unwrap();
        assert_eq!(terminal["code"],expected,"{operation}/{diagnostic}: {records:?}");
        assert_eq!(terminal["settlement"],"uncertain");assert!(!terminal["dependencies"].as_array().unwrap().is_empty());
        assert_eq!(product["result"]["recording"]["failed"],true);
        assert_eq!(product["result"]["recording"]["settlement_confirmed"],false);
        let calls=fs::read_to_string(calls).unwrap();
        assert_eq!(calls.lines().collect::<Vec<_>>(),if operation=="interaction_record" {vec!["interaction_record"]}else{vec!["interaction_record","interaction_append"]},"no replay or settlement write after uncertainty");
        let stored=row(&dir.path().join("state.sqlite"));assert_eq!(stored["lifecycle"],"pending");
        if operation=="interaction_record" {assert_eq!(product["result"]["turns"],0);}
    }
}
#[test]
fn lost_admission_acknowledgement_stops_without_retry_or_model_execution() {
    let (dir,mut r)=fixture("plain");let launcher=dir.path().join("loss.py");
    fs::write(&launcher,r#"import json,sys,subprocess
line=sys.stdin.buffer.readline();r=json.loads(line)
p=subprocess.run([sys.argv[1],'invoke'],input=line,capture_output=True);assert p.returncode==0
print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',component='mrc-state',level='error',request_id=r['request_id'],code='output_delivery_failed',message='Fixture lost acknowledgement',outcome='delivery_failed')),file=sys.stderr)
sys.exit(3)
"#).unwrap();
    r["config"]["recording"]["state_endpoint"]=json!({"command":"python3","args":[launcher,support::binary("state/target/debug/mrc-state")]});
    let (exit,product,records)=run(&r);assert_eq!(exit,1);assert_eq!(records.last().unwrap()["settlement"],"uncertain");
    assert_eq!(product["result"]["turns"],0);assert!(product["result"]["recording"]["interaction_id"].is_null());
    let row=row(&dir.path().join("state.sqlite"));assert_eq!(row["lifecycle"],"pending");assert_eq!(row["input"],r["input"]["items"]);
}

#[test]
fn unstructured_turn_diagnostics_stop_effects_but_retain_valid_partial_evidence() {
    let (dir,r)=fixture("normal");
    let script=dir.path().join("turn.py");
    fs::write(&script,TURN.replace("pass # No arbitrary diagnostics on the machine error stream.","print('diagnostic-sentinel',file=sys.stderr)")).unwrap();
    let (exit,product,records)=run(&r);
    assert_eq!(exit,1);assert_eq!(records.last().unwrap()["code"],"turn_protocol_invalid");
    assert_eq!(product["result"]["result_complete"],false);
    assert!(!dir.path().join("state.sqlite.effects").exists());
    let stored=row(&dir.path().join("state.sqlite"));
    assert_eq!(stored["outcome"],"unknown");
    let evidence=stored["evidence"].as_array().unwrap().iter().find(|e|e["source"]=="turn").unwrap();
    assert_eq!(evidence["data"]["observation"]["reporting_state"],"malformed");
    assert_eq!(evidence["data"]["product_valid"],true);
    assert_eq!(evidence["data"]["product"]["result"]["turn"]["calls"].as_array().unwrap().len(),2);
    assert!(!stored.to_string().contains("diagnostic-sentinel"));
}

#[test]
fn state_receipt_rejection_retains_invariant_and_dependency() {
    let (dir,mut request)=fixture("plain");let proxy=dir.path().join("wrong-count.py");
    fs::write(&proxy,r#"import json,sys,subprocess
r=json.loads(sys.stdin.buffer.readline())
p=subprocess.run([sys.argv[1],'invoke'],input=json.dumps(r)+'\n',text=True,capture_output=True)
if p.stdout:
 product=json.loads(p.stdout)
 if r['operation']=='interaction_append':
  product['result']['receipt']['evidence_count']+=1
  with open(sys.argv[2],'a') as log:log.write('append\n')
 print(json.dumps(product))
sys.stderr.write(p.stderr);sys.exit(p.returncode)
"#).unwrap();
    let calls=dir.path().join("append-calls");
    request["config"]["recording"]["state_endpoint"]=json!({"command":"python3","args":[proxy,support::binary("state/target/debug/mrc-state"),calls]});
    let (exit,_,records)=run(&request);assert_eq!(exit,1);
    let diagnostic=records.iter().find(|r|r["facts"]["check"]=="recording_invariants").expect("owner evidence");
    let comparison=&diagnostic["facts"]["comparison"]["mismatches"][0];
    assert_eq!(comparison["field"],"receipt.evidence_count");
    assert_eq!(comparison["observed"].as_u64().unwrap(),comparison["expected"].as_u64().unwrap()+1);
    assert!(diagnostic["dependencies"].as_array().is_some_and(|a|!a.is_empty()));
    assert!(records.last().unwrap()["causes"].as_array().unwrap().contains(&diagnostic["report_id"]));
    assert_eq!(records.last().unwrap()["settlement"],"uncertain");
    assert_eq!(fs::read_to_string(calls).unwrap(),"append\n");
    assert!(!serde_json::to_string(&records).unwrap().contains("credential-sentinel"));
}

#[test]
fn malformed_state_diagnostics_do_not_acknowledge_admission_or_start_turn() {
    let (dir,mut r)=fixture("plain");let launcher=dir.path().join("invalid-state.py");
    fs::write(&launcher,r#"import sys,subprocess
line=sys.stdin.buffer.readline()
p=subprocess.run([sys.argv[1],'invoke'],input=line,capture_output=True);assert p.returncode==0
sys.stdout.buffer.write(p.stdout)
print('diagnostic-sentinel',file=sys.stderr)
"#).unwrap();
    r["config"]["recording"]["state_endpoint"]=json!({"command":"python3","args":[launcher,support::binary("state/target/debug/mrc-state")]});
    let (exit,product,records)=run(&r);assert_eq!(exit,1);
    assert_eq!(records.last().unwrap()["code"],"recording_protocol_invalid");
    assert_eq!(records.last().unwrap()["settlement"],"uncertain");
    assert_eq!(product["result"]["turns"],0);
    assert_eq!(product["result"]["recording"]["settlement_confirmed"],false);
    let stored=row(&dir.path().join("state.sqlite"));assert_eq!(stored["lifecycle"],"pending");
    assert!(!stored.to_string().contains("diagnostic-sentinel"));
}

#[test]
fn wrong_trace_state_receipt_stops_before_model_but_keeps_original_committed_metadata() {
    let (dir,mut r)=fixture("plain");let launcher=dir.path().join("wrong-trace.py");
    fs::write(&launcher,r#"import json,sys,subprocess
line=sys.stdin.buffer.readline()
p=subprocess.run([sys.argv[1],'invoke'],input=line,capture_output=True)
if p.stdout:
 product=json.loads(p.stdout);product['trace_id']='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'
 print(json.dumps(product))
sys.stderr.buffer.write(p.stderr);sys.exit(p.returncode)
"#).unwrap();
    r["config"]["recording"]["state_endpoint"]=json!({"command":"/usr/bin/python3","args":[launcher,support::binary("state/target/debug/mrc-state")]});
    r["config"]["turn_endpoint"]=json!({"command":"/usr/bin/python3","args":["-c",format!("from pathlib import Path; Path({:?}).touch()",dir.path().join("model-called"))]});
    let (exit,product,records)=run(&r);assert_eq!(exit,1);assert_eq!(records.last().unwrap()["code"],"recording_protocol_invalid");
    assert_eq!(product["trace_id"],r["trace_id"]);assert!(!dir.path().join("model-called").exists());
    let db=dir.path().join("state.sqlite");let retained=row(&db);assert_eq!(retained["lifecycle"],"pending");assert_eq!(retained["execution"]["trace_id"],r["trace_id"]);
    // Legacy records need no invented execution metadata, even when retrieved in a new trace.
    let old=state(&db,"interaction_record",json!({"scope_id":"old-scope","expected_history_head":0,"input":[],"execution":{}}));
    let got=state(&db,"interaction_get",json!({"interaction_id":old["result"]["interaction"]["id"]}));
    assert_eq!(got["result"]["interaction"]["execution"],old["result"]["interaction"]["execution"]);
    assert!(got["result"]["interaction"]["execution"].get("trace_id").is_none());
}

#[test]
fn provider_error_is_referenced_without_copying_its_body_into_run_or_state() {
    let (dir,mut request)=fixture("plain");
    let source=json!({"name":"openai","code":"unsupported_value","message":"Original provider explanation",
        "request_id":"provider-42","redacted":true});
    let record=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","component":"mrc-turn","level":"error",
        "trace_id":request["trace_id"],"timestamp_ms":123,"code":"provider_request_rejected",
        "message":"Provider rejected the request","outcome":"failed","facts":{"provider":source,"http_status":400,"field":"reasoning.effort"}});
    let script=format!("import json,sys\nr=json.loads(sys.stdin.readline())\ne=json.loads({:?})\ne['request_id']=r['request_id']\nprint(json.dumps(e),file=sys.stderr)\nsys.exit(1)\n",record.to_string());
    let path=dir.path().join("provider-failure.py");fs::write(&path,script).unwrap();
    request["config"]["turn_endpoint"]=json!({"command":"/usr/bin/python3","args":[path]});
    let (exit,product,records)=run(&request);assert_eq!(exit,1);
    assert_eq!(records.last().unwrap()["causes"],json!([record["report_id"]]));
    let evidence=&product["result"]["evidence"]["model_responses"][0]["observation"];
    assert_eq!(evidence["terminal_summary"]["report_id"],record["report_id"]);
    assert_eq!(records.last().unwrap()["dependencies"][0],evidence["observation_ref"]);
    let stored=row(&dir.path().join("state.sqlite"));
    let retained=stored["evidence"].as_array().unwrap().iter().find(|v|v["source"]=="turn").unwrap();
    assert_eq!(retained["data"]["observation"],*evidence);
    for bytes in [stored.to_string(),product.to_string(),serde_json::to_string(&records).unwrap()]{
        for excluded in ["Original provider explanation","reasoning.effort","provider-42","credential-sentinel"]{assert!(!bytes.contains(excluded));}
    }
}

#[test]
fn full_product_preserves_state_evidence_and_artifact_captures() {
 let (dir,request)=fixture("normal");
 let (exit,product,records)=run(&request);assert_eq!(exit,0,"{records:?}");
 let result=&product["result"];assert_eq!(result["texts"],json!(["done"]));
 for field in ["history","model_responses","execution_responses"] {assert!(!result["evidence"][field].as_array().unwrap().is_empty());}
 assert!(result["evidence"]["interaction_items"].as_array().unwrap().len()>=request["input"]["items"].as_array().unwrap().len());
 let stored=row(&dir.path().join("state.sqlite"));assert_eq!(stored["outcome"],"completed");
 assert!(stored["evidence"].as_array().unwrap().iter().any(|e|e["source"]=="turn"&&e["data"]["product_valid"]==true));
 assert_eq!(stored["conversation"].as_array().unwrap().iter().filter(|e|e["kind"]=="tool_result").count(),2);
 assert!(result["evidence"]["artifacts"].as_array().unwrap().iter().any(|a|a["calls"][0]["delivery"]["reference"]["exchange"]["stdout"].is_string()));
 let captures=std::fs::read_dir(dir.path().join("artifacts")).unwrap().count();assert!(captures>0);
 assert!(product.to_string().contains("opaque-reasoning"));
}

#[test]
fn compact_completion_settles_success_with_large_recorded_evidence() {
    let (dir,mut request)=fixture("plain");
    request["config"]["include_evidence"]=json!(false);
    // Each dependency reply is valid and within its own bound. Duplicating it
    // together with replay history would exceed Run's 32MiB completion bound.
    request["input"]["history"]=json!([{"type":"message","message":{"role":"user","content":"h".repeat(12_000_000)}}]);
    request["config"]["turn_endpoint"]=json!({"command":"/usr/bin/python3","args":["-c",r#"import json,sys
r=json.loads(sys.stdin.buffer.readline())
print(json.dumps(dict(trace_id=r['trace_id'],protocol='mrc-component',version=1,request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text='finished answer',calls=[],continuation={'opaque':'c'*10_000_000}),provider_response={'evidence':'x'*5_000_000}))))
"#]});
    let (exit,product,records)=run(&request);
    assert_eq!(exit,0,"{records:?}");
    assert!(records.is_empty());
    let result=&product["result"];
    assert_eq!(result["result_complete"],true);
    assert_eq!(result["texts"],json!(["finished answer"]));
    assert_eq!(result["recording"]["settlement_confirmed"],true);
    assert!(result.get("evidence").is_none());
    assert!(serde_json::to_vec(&product).unwrap().len()<4096);
    let stored=row(&dir.path().join("state.sqlite"));
    assert_eq!(stored["lifecycle"],"settled");
    assert_eq!(stored["outcome"],"completed");
    assert_eq!(stored["response"]["summary"]["texts"],json!(["finished answer"]));
    let evidence=stored["evidence"].as_array().unwrap().iter().find(|e|e["source"]=="turn").unwrap();
    assert_eq!(evidence["data"]["product"]["result"]["provider_response"]["evidence"].as_str().unwrap().len(),5_000_000);
}

#[test]
fn compact_failure_preserves_provider_cause_without_diagnostic_product() {
    let (dir,mut request)=fixture("plain");
    request["config"]["include_evidence"]=json!(false);
    request["config"]["turn_endpoint"]=json!({"command":"/usr/bin/python3","args":["-c",r#"import json,sys
r=json.loads(sys.stdin.buffer.readline())
print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],timestamp_ms=1,component='mrc-turn',request_id=r['request_id'],level='error',outcome='failed',code='provider_response_failed',message='The provider rejected this invocation')),file=sys.stderr)
sys.exit(1)
"#]});
    let (exit,product,records)=run(&request);
    assert_eq!(exit,1,"failed dependency without a product: {records:?}");
    assert_eq!(records.last().unwrap()["causes"].as_array().unwrap().len(),1);
    assert_eq!(records.last().unwrap()["dependencies"].as_array().unwrap().len(),1);
    assert!(!serde_json::to_string(&records).unwrap().contains("The provider rejected this invocation"));
    assert_eq!(product["result"]["result_complete"],false);
    assert!(product["result"].get("evidence").is_none());
    assert_eq!(row(&dir.path().join("state.sqlite"))["outcome"],"failed");
}

#[test]
fn rejected_evidence_append_settles_failure_without_retrying_the_evidence() {
    let (dir,r)=fixture("normal");
    let proxy=dir.path().join("state-proxy.py");
    let source=fs::read_to_string(&proxy).unwrap();
    fs::write(&proxy,source.replace("p=subprocess.run([sys.argv[1],'invoke']",r#"if r['operation']=='interaction_append' and any(v['kind']=='tool_result' for v in r['input']['conversation']):
 import sqlite3
 with sqlite3.connect(r['config']['database_path']) as db:
  db.execute("CREATE TRIGGER reject_evidence BEFORE UPDATE ON scoped_interactions WHEN NEW.evidence_json != OLD.evidence_json BEGIN SELECT RAISE(ABORT,'fixture rejected evidence'); END")
p=subprocess.run([sys.argv[1],'invoke']"#)).unwrap();
    let (exit,product,_)=run(&r);
    assert_eq!(exit,1);
    assert_eq!(product["result"]["tool_calls_completed"],1);
    let recording=&product["result"]["recording"];
    assert_eq!(recording["failed"],true);
    assert_eq!(recording["settlement_confirmed"],true);
    assert_eq!(recording["unrecorded_conversation_count"],1);
    assert_eq!(recording["failure_stage"],"receipt");
    let db=dir.path().join("state.sqlite");let stored=row(&db);
    assert_eq!(stored["lifecycle"],"settled");assert_eq!(stored["outcome"],"failed");
    assert_eq!(stored["response"]["summary"]["error"],"recording_failed");
    assert_eq!(fs::read_to_string(dir.path().join("state.sqlite.effects")).unwrap(),"0\n");
    let next=state(&db,"interaction_record",json!({"scope_id":"scope","expected_history_head":1,"input":[],"execution":{}}));
    assert_eq!(next["result"]["interaction"]["ordinal"],2);
}

#[test]
fn lost_append_acknowledgement_does_not_retry_or_guess_settlement_counts() {
    let (dir,r)=fixture("normal");
    let proxy=dir.path().join("state-proxy.py");let source=fs::read_to_string(&proxy).unwrap();
    fs::write(&proxy,source.replace("sys.stdout.write(p.stdout);",r#"if r['operation']=='interaction_append' and any(v['kind']=='tool_result' for v in r['input']['conversation']):
 assert p.returncode==0,p.stderr
 sys.exit(0)
sys.stdout.write(p.stdout);"#)).unwrap();
    let (exit,product,_)=run(&r);assert_eq!(exit,1);
    assert_eq!(product["result"]["recording"]["failed"],true);
    assert_eq!(product["result"]["recording"]["settlement_confirmed"],false);
    let stored=row(&dir.path().join("state.sqlite"));assert_eq!(stored["lifecycle"],"pending");
    assert_eq!(stored["conversation"].as_array().unwrap().iter().filter(|v|v["kind"]=="tool_result").count(),1);
    assert_eq!(fs::read_to_string(dir.path().join("state.sqlite.effects")).unwrap(),"0\n");
}

#[test]
fn submitter_provenance_is_stored_independently_of_conversation_roles() {
    for actor in [json!({"kind":"user"}),json!({"kind":"model","id":"wizard"})] {
        let (dir,mut request)=fixture("plain");
        request["config"]["recording"]["actor"]=actor.clone();
        let mut normalized=request.clone();
        protocol::interfaces::run::normalize(&mut normalized).unwrap();
        let _:protocol::component::Request<protocol::interfaces::run::Input,protocol::interfaces::run::Config>=serde_json::from_value(normalized).unwrap();
        let (exit,product,reports)=run(&request);
        assert_eq!(exit,0,"{reports:?}");
        assert_eq!(product["result"]["recording"]["settlement_confirmed"],true);
        let record=row(&dir.path().join("state.sqlite"));
        assert_eq!(record["actor"],actor);
        assert!(record["conversation"].as_array().unwrap().iter().any(|e|e["kind"]=="message" && e["role"]=="user"));
    }
}

#[test]
fn configured_busy_timeout_reaches_state_receipts() {
    let (dir, mut request) = fixture("plain");
    request["config"]["recording"]["busy_timeout_ms"] = json!(1234);
    let proxy = dir.path().join("state-proxy.py");
    let source = fs::read_to_string(&proxy).unwrap().replace(
        "r=json.loads(sys.stdin.buffer.readline())",
        "r=json.loads(sys.stdin.buffer.readline())\nassert r['config']['busy_timeout_ms']==1234",
    );
    fs::write(proxy, source).unwrap();
    let (code, _, _) = run(&request);
    assert_eq!(code, 0);
    assert_eq!(row(&dir.path().join("state.sqlite"))["lifecycle"], "settled");
}
