use protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Public executable integration only. Explicit test executable selections are
// required; no build of or imports from sibling implementations.
mod support;
use support::*;
use serde_json::{Value, json};

struct Stores { directory: Directory, state: Value, understanding: Value, policy: Value }
impl Stores {
    fn new() -> Self {
        let directory = Directory::new();
        let selected = |component: &str| {
            let key = format!("MRC_CONTEXT_TEST_{}", component.to_uppercase());
            let command = std::env::var(&key).expect("select dependency executable with MRC_CONTEXT_TEST_* env");
            source(&command, vec!["invoke".into()], &directory.0.join(format!("{component}.sqlite")))
        };
        let stores = Self { state:selected("state"), understanding:selected("understanding"), policy:selected("policy"), directory };
        for (source, protocol) in [(&stores.state,"mrc-component"), (&stores.understanding,"mrc-component"), (&stores.policy,"mrc-component")] {
            let response = query(source, protocol, "database_init", json!({}));
            assert_eq!(response["protocol"], "mrc-component");
        }
        stores
    }
    fn build(&self) -> Value {
        let mut r = request(&self.state);
        r["config"]["understanding"] = self.understanding.clone();
        r["config"]["policy"] = self.policy.clone();
        r["config"]["history_page_size"] = json!(1);
        r
    }
    fn record(&self, scope: &str, text: &str, settled: bool) -> Value {
        let head = query(&self.state, "mrc-component", "history_read", json!({"scope_id":scope,"after_ordinal":0,"limit":1}))["result"]["through_ordinal"].clone();
        let mut input = json!({"scope_id":scope,"expected_history_head":head,"input":text,"execution":null});
        if settled { input["settlement"] = json!({"outcome":"completed","conversation":[
            {"kind":"message","role":"user","content":text}],"response":null}); }
        let response = query(&self.state, "mrc-component", "interaction_record", input);
        assert_eq!(response["protocol"], "mrc-component"); response["result"]["interaction"].clone()
    }
    fn publish(&self, ordinal: u64, boundary: Option<&str>) {
        let result = query(&self.understanding, "mrc-component", "publish", json!({"scope_id":"scope",
            "understanding_type":"consolidation","expected_revision":0,"content":"revisable understanding",
            "coverage":{"through_ordinal":ordinal,"through_interaction_id":boundary}}));
        assert_eq!(result["protocol"], "mrc-component");
    }
    fn put(&self, doc: &str, expected: u64, content: &str) {
        let response = query(&self.policy, "mrc-component", "document_put", json!({"document_id":doc,
            "expected_revision":expected,"title":"title","content":content}));
        assert_eq!(response["protocol"], "mrc-component");
    }
    fn history(&self) -> Value {
        query(&self.state, "mrc-component", "history_read", json!({"scope_id":"scope","after_ordinal":0,"limit":1000}))["result"].clone()
    }
}
fn query(source: &Value, protocol: &str, operation: &str, input: Value) -> Value {
    machine(source["endpoint"]["command"].as_str().unwrap(),
        &source["endpoint"]["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect::<Vec<_>>(),
        &json!({"trace_id":"11111111-1111-4111-8111-111111111111","protocol":protocol,"version":1,"operation":operation,"input":input,"config":source["config"]}))
}
fn prepared(response: &Value) {
    assert_eq!(response["protocol"], "mrc-component", "{response}");
    assert!(response.get("error").is_none());
    assert_eq!(response["result"]["sources"]["history"]["complete"], true);
    assert_eq!(response["result"]["history"].as_array().unwrap().last().unwrap(),
        &json!({"type":"message","message":{"role":"user","content":"current"}}));
    let result = &response["result"];
    let used = serde_json::to_vec(&json!({"instructions":result["instructions"],"history":result["history"]})).unwrap().len();
    assert_eq!(result["budget"]["used"], used);
}

fn synthesis_request(stores:&Stores, body:&str)->Value {
    let run=std::env::var("MRC_CONTEXT_TEST_RUN").expect("select built Run");
    let execute=std::env::var("MRC_CONTEXT_TEST_EXECUTE").expect("select built Execute");
    let turn=stores.directory.script("synthesis-turn.py",&format!(r#"
import json, sys, subprocess
r=json.loads(sys.stdin.readline())
assert r['input']['tools']==[]
assert 'fixed instructions' in r['config']['settings']['instructions']
assert 'runtime governing' in r['config']['settings']['instructions']
assert 'explicit governing' in r['config']['settings']['instructions']
{body}
text='Replacement understanding: retain the requirement; assistant effects remain unverified.'
output=[dict(type='message',role='assistant',status='completed',content=[dict(type='output_text',text=text)])]
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],
 result=dict(result_complete=True,turn=dict(text=text,calls=[],continuation=dict(version=1,provider='openai_responses',output=output))))))
"#));
    let build=stores.build();
    json!({"protocol":"mrc-component","version":1,"trace_id":build["trace_id"],"request_id":"r","operation":"consolidate",
      "input":{"scope_id":"scope","instructions":"fixed instructions"},
      "config":{"context":{"endpoint":{"command":std::env::var("MRC_CONTEXT_TEST_CONTEXT").unwrap(),"args":["invoke"]},"policies":[],"config":{
        "state":build["config"]["state"],"policy":build["config"]["policy"],"understanding":build["config"]["understanding"],
        "replay_format":"openai_responses_v1","history_projection":"conversation_v1","budget_bytes":1048576,"max_source_bytes":33554432,"history_page_size":100,"max_history_interactions":10000,"source_timeout_seconds":0,"build_timeout_seconds":0}},
       "run_endpoint":{"command":run,"args":["invoke"]},"cwd":null,"credentials":{"type":"snapshot","access_token":"transient-not-recorded","expires_at":4102444800u64},
       "execution":{"settings":{"model":"synthetic","instructions":"runtime governing\nexplicit governing","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
        "turn_endpoint":{"command":"/usr/bin/python3","args":[turn]},"execute_endpoint":{"command":execute,"args":["invoke"]},"tool_binaries":[],"tool_config":{},"max_turns":1,"max_tool_calls":0,"request_timeout_seconds":10,"tool_timeout_seconds":10}}})
}

fn failed_input(stores:&Stores,text:&str)->Value {
    let head=stores.history()["through_ordinal"].clone();
    query(&stores.state,"mrc-component","interaction_record",json!({"scope_id":"scope","expected_history_head":head,
        "input":[{"type":"message","message":{"role":"user","content":text}}],"execution":null,
        "settlement":{"outcome":"failed","conversation":[],"response":null}}))["result"]["interaction"].clone()
}
fn current_understanding(stores:&Stores)->Value {
    query(&stores.understanding,"mrc-component","current",json!({"scope_id":"scope","understanding_type":"consolidation"}))["result"]["understanding"].clone()
}

// Exercise the actual Run publisher and required stdout exchange, not a CLI
// suppression rule. The listener has no knowledge of consolidation semantics.
fn observe(stores: &Stores, mut request: Value) -> (Value, Vec<protocol::output::Record>) {
    use std::{io::{BufRead, BufReader}, os::unix::net::UnixListener};
    let socket = stores.directory.0.join("output.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    request["output_targets"] = json!([{"id":"observer","socket_path":socket,
        "select":{"kinds":["diagnostic","error","warning","text","result","lifecycle","data"]}}]);
    let response = consolidate(&request);
    let mut records = Vec::new();
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => panic!("Output accept: {error}"),
        };
        stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        for line in BufReader::new(stream).lines() {
            records.push(protocol::codec::decode::<protocol::output::Record>(line.unwrap().as_bytes(), 1024*1024).unwrap());
        }
    }
    (response, records)
}

#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn synthesis_is_an_internal_exchange_and_only_publication_is_the_public_product() {
    use protocol::output::Kind;
    for outcome in ["published", "synthesis_failed", "publication_conflict"] {
        let stores = Stores::new();
        let first = failed_input(&stores, "requirement");
        let history = stores.history();
        let body = match outcome {
            "synthesis_failed" => "sys.exit(1)".to_owned(),
            "publication_conflict" => {
                let competing = json!({"protocol":"mrc-component","version":1,
                    "trace_id":"11111111-1111-4111-8111-111111111111","operation":"publish",
                    "config":stores.understanding["config"],"input":{"scope_id":"scope",
                    "understanding_type":"consolidation","expected_revision":0,"content":"competing",
                    "coverage":{"through_ordinal":1,"through_interaction_id":first["id"]}}});
                format!("p=subprocess.run({},input={}+'\\n',text=True,capture_output=True)\nassert p.returncode==0,p.stderr",
                    serde_json::to_string(&vec![stores.understanding["endpoint"]["command"].as_str().unwrap(),"invoke"]).unwrap(),
                    serde_json::to_string(&competing.to_string()).unwrap())
            },
            _ => String::new(),
        };
        let (response, records) = observe(&stores, synthesis_request(&stores, &body));
        assert_eq!(stores.history(), history, "synthesis must not record a fake conversation");
        assert!(!records.is_empty());
        for record in &records {
            assert_eq!(record.target_id, "observer");
            assert_eq!(record.trace_id.to_string(), "11111111-1111-4111-8111-111111111111");
            if record.component == "mrc-run" {
                assert!(!matches!(record.kind, Kind::Text | Kind::Result | Kind::Lifecycle), "{record:?}");
                assert!(!record.surface.starts_with("conversation."), "{record:?}");
            }
        }
        let products = records.iter().filter(|r| r.component == "mrc-consolidate" && r.kind == Kind::Result).count();
        if outcome == "published" {
            assert_eq!(products, 1);
            assert_eq!(response["result"]["understanding"]["revision"], 1);
            assert!(records.iter().any(|r| r.component == "mrc-run" && r.surface == "run.stats"));
        } else {
            assert_eq!(products, 0, "internal synthesis success is not publication success");
            assert!(response.get("result").is_none());
            assert!(records.iter().any(|r| r.component == "mrc-consolidate" && r.kind == Kind::Error));
            if outcome == "publication_conflict" { assert_eq!(response["code"], "conflict"); }
            else { assert!(records.iter().any(|r| r.component == "mrc-run" && r.kind == Kind::Error)); }
        }
    }
}

#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn consolidation_publishes_captured_coverage_and_next_build_uses_only_tail() {
    let stores=Stores::new();
    let first=failed_input(&stores,"covered earlier");
    stores.publish(1,first["id"].as_str());
    let captured=failed_input(&stores,"retain this requirement");
    let before=stores.history();
    let late=json!({"protocol":"mrc-component","version":1,"trace_id":"11111111-1111-4111-8111-111111111111","operation":"interaction_record",
        "config":stores.state["config"],"input":{"scope_id":"scope","expected_history_head":2,
        "input":[{"type":"message","message":{"role":"user","content":"later tail"}}],"execution":null,
        "settlement":{"outcome":"failed","conversation":[],"response":null}}});
    let body=format!(r#"
content=json.dumps(r['input'])
assert 'revisable understanding' in content
assert 'retain this requirement' in content
assert 'covered earlier' not in content
assert 'later tail' not in content
p=subprocess.run({},input={}+'\n',text=True,capture_output=True)
assert p.returncode==0, p.stderr
"#,serde_json::to_string(&vec![stores.state["endpoint"]["command"].as_str().unwrap(),"invoke"]).unwrap(),
        serde_json::to_string(&late.to_string()).unwrap());
    let mut request=synthesis_request(&stores,&body);
    request["config"]["execution"]["output_mode"]=json!("stream");
    let result=consolidate(&request);
    assert!(result.get("result").is_some(),"{result}");
    assert_eq!(result["result"]["understanding"]["revision"],2);
    assert_eq!(result["result"]["understanding"]["coverage"],json!({"through_ordinal":2,"through_interaction_id":captured["id"]}));
    assert_eq!(result["result"]["sources"]["consolidation"]["revision"],1);
    let after=stores.history();
    assert_eq!(&after["entries"].as_array().unwrap()[..2],before["entries"].as_array().unwrap());
    assert_eq!(after["entries"].as_array().unwrap().len(),3); // synthesis is not recorded
    assert!(!after.to_string().contains("transient-not-recorded"));
    assert!(!current_understanding(&stores).to_string().contains("transient-not-recorded"));
    let mut build=stores.build();build["config"]["history_projection"]=json!("conversation_v1");
    let next=context(&build);
    assert_eq!(next["result"]["sources"]["history"]["after_ordinal"],2);
    let input=next["result"]["history"].to_string();
    assert!(input.contains("Replacement understanding"));assert!(input.contains("later tail"));
    assert!(!input.contains("retain this requirement"));assert!(!input.contains("covered earlier"));
}

#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn covered_large_tool_result_does_not_consume_consolidation_source_budget() {
    let stores=Stores::new();
    let large="covered-tool-body-".to_owned()+&"x".repeat(128*1024);
    let conversation=json!([
        {"kind":"message","role":"user","content":"covered question"},
        {"kind":"tool_result","call_id":"covered-call","result":large}
    ]);
    let recorded=query(&stores.state,"mrc-component","interaction_record",json!({
        "scope_id":"scope","expected_history_head":0,"input":null,"execution":null,
        "settlement":{"outcome":"completed","conversation":conversation,"response":null}
    }));
    assert!(recorded.get("result").is_some(),"{recorded}");
    let boundary=&recorded["result"]["interaction"];
    stores.publish(1,boundary["id"].as_str());
    let tail=failed_input(&stores,"new short requirement");
    let mut request=synthesis_request(&stores,r#"
content=json.dumps(r['input'])
assert 'revisable understanding' in content
assert 'new short requirement' in content
assert 'covered question' not in content
assert 'covered-tool-body-' not in content
assert 'x'*131072 not in content
"#);
    request["config"]["context"]["config"]["max_source_bytes"]=json!(65_536);
    let result=consolidate(&request);
    assert!(result.get("result").is_some(),"{result}");
    assert_eq!(result["result"]["understanding"]["revision"],2);
    assert_eq!(result["result"]["understanding"]["coverage"],json!({
        "through_ordinal":2,"through_interaction_id":tail["id"]
    }));
    assert_eq!(result["result"]["sources"]["consolidation"]["revision"],1);
    let original=query(&stores.state,"mrc-component","interaction_get",json!({
        "scope_id":"scope","interaction_id":boundary["id"],"include_evidence":false
    }));
    assert_eq!(original["result"]["interaction"]["conversation"],conversation);
    assert_eq!(original["result"]["interaction"]["conversation"][1]["result"],large);
}

#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn consolidation_failure_pending_and_publication_conflict_preserve_accepted_revision() {
    let stores=Stores::new();
    let first=failed_input(&stores,"requirement");
    stores.publish(1,first["id"].as_str());
    failed_input(&stores,"new material");
    let before=current_understanding(&stores);
    let history=stores.history();
    let failure=consolidate(&synthesis_request(&stores,"sys.exit(1)"));
    assert!(failure.get("result").is_none(),"{failure}");
    assert_eq!(current_understanding(&stores),before);
    assert_eq!(stores.history(),history);
    let competing=json!({"protocol":"mrc-component","version":1,"trace_id":"11111111-1111-4111-8111-111111111111","operation":"publish",
        "config":stores.understanding["config"],"input":{"scope_id":"scope","understanding_type":"consolidation","expected_revision":1,
            "content":"concurrently accepted","coverage":before["coverage"]}});
    let body=format!("p=subprocess.run({},input={}+'\\n',text=True,capture_output=True)\nassert p.returncode==0,p.stderr",
        serde_json::to_string(&vec![stores.understanding["endpoint"]["command"].as_str().unwrap(),"invoke"]).unwrap(),
        serde_json::to_string(&competing.to_string()).unwrap());
    let conflict=consolidate(&synthesis_request(&stores,&body));
    assert_eq!(conflict["code"],"conflict","{conflict}");
    assert_eq!(current_understanding(&stores)["content"],"concurrently accepted");
    assert_eq!(current_understanding(&stores)["revision"],2);
    assert_eq!(stores.history(),history);
    let pending=query(&stores.state,"mrc-component","interaction_record",json!({"scope_id":"scope","expected_history_head":2,"input":null,"execution":null}));
    assert!(pending.get("result").is_some());
    let request=synthesis_request(&stores,"raise AssertionError('must not invoke model')");
    let rejected=consolidate(&request);
    assert_eq!(rejected["code"],"history_pending","{rejected}");
    assert_eq!(current_understanding(&stores)["revision"],2);
}

#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn lost_publication_reply_is_uncertain_without_retry_or_additional_model_calls() {
    let stores=Stores::new();
    failed_input(&stores,"important requirement");
    let count=stores.directory.0.join("model-calls");
    let body=format!("with open({},'a') as f: f.write('called\\n')",serde_json::to_string(count.to_str().unwrap()).unwrap());
    let mut request=synthesis_request(&stores,&body);
    let wrapper=stores.directory.script("understanding-lost-reply.py",&format!(r#"
import json, sys, subprocess
r=json.loads(sys.stdin.readline())
p=subprocess.run({},input=json.dumps(r)+'\n',text=True,capture_output=True)
if r['operation']=='publish' and p.returncode==0:
    print('lost valid publication reply')
else:
    sys.stdout.write(p.stdout); sys.stderr.write(p.stderr); sys.exit(p.returncode)
"#,serde_json::to_string(&vec![stores.understanding["endpoint"]["command"].as_str().unwrap(),"invoke"]).unwrap()));
    request["config"]["context"]["config"]["understanding"]["endpoint"]=json!({"command":"/usr/bin/python3","args":[wrapper]});
    let result=consolidate(&request);
    assert!(result.get("result").is_none(),"{result}");
    assert_eq!(result["settlement"],"uncertain","{result}");
    assert_eq!(current_understanding(&stores)["revision"],1); // side effect actually happened
    assert_eq!(std::fs::read_to_string(count).unwrap(),"called\n");
    assert_eq!(stores.history()["entries"].as_array().unwrap().len(),1);
}

#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn invalid_or_oversized_synthesis_and_input_budget_do_not_publish() {
    let stores=Stores::new();failed_input(&stores,"important requirement");
    for text in ["   ".to_owned(),"x".repeat(512*1024+1)] {
        let request=synthesis_request(&stores,"");
        let path=request["config"]["execution"]["turn_endpoint"]["args"][0].as_str().unwrap();
        let script=std::fs::read_to_string(path).unwrap();
        let script=script.replace("text='Replacement understanding: retain the requirement; assistant effects remain unverified.'",&format!("text={}",serde_json::to_string(&text).unwrap()));
        std::fs::write(path,script).unwrap();
        let response=consolidate(&request);
        assert_eq!(response["code"],"source_protocol_invalid","{response}");
        assert!(current_understanding(&stores).is_null());
    }
    let mut request=synthesis_request(&stores,"raise AssertionError('must not invoke model')");
    request["config"]["context"]["config"]["budget_bytes"]=json!(1);
    assert_eq!(consolidate(&request)["code"],"budget_exceeded");
    assert!(current_understanding(&stores).is_null());
    assert_eq!(stores.history()["entries"].as_array().unwrap().len(),1);
}

#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn required_product_delivery_failure_reports_confirmed_publication() {
    use std::{io::Write,process::{Command,Stdio}};
    let stores=Stores::new();failed_input(&stores,"requirement");
    let request=synthesis_request(&stores,"");
    let mut child=Command::new(CONSOLIDATE).arg("invoke").stdin(Stdio::piped())
        .stdout(std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap())
        .stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{request}\n").as_bytes()).unwrap();
    let output=child.wait_with_output().unwrap();
    assert_eq!(output.status.code(),Some(3));
    let record:Value=error_test::terminal(&output.stderr).unwrap();
    assert_eq!(record["code"],"output_delivery_failed");
    assert!(record.get("settlement").is_none());
    assert_eq!(record["facts"]["publication_completed"],true);
    assert_eq!(record["facts"]["revision"],1); // Delivery cannot undo confirmed publication.
    assert_eq!(current_understanding(&stores)["revision"],1);
    assert_eq!(stores.history()["entries"].as_array().unwrap().len(),1);
}

#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn consolidation_model_wait_does_not_consume_preparation_or_publication_budget() {
    let stores = Stores::new();
    failed_input(&stores, "history to consolidate");
    let mut request = synthesis_request(&stores, "import time; time.sleep(2.2)");
    request["config"]["context"]["config"]["build_timeout_seconds"] = json!(2);
    request["config"]["context"]["config"]["source_timeout_seconds"] = json!(2);
    let result = consolidate(&request);
    assert!(result.get("result").is_some(), "{result}");
    assert_eq!(current_understanding(&stores)["revision"], 1);
}
