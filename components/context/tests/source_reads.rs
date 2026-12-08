//! Public executable integration only. Explicit test executable selections are
//! required; no build of or imports from sibling implementations.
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

#[test]
#[ignore = "requires explicitly selected independently built State/Understanding/Policy executables"]
fn no_consolidation_and_policy_order_use_real_stores_without_mutation() {
    let stores = Stores::new();
    stores.put("a", 0, "first pinned"); stores.put("a", 1, "not selected latest"); stores.put("b", 0, "second");
    let mut request = stores.build();
    request["input"]["policies"] = json!([{"document_id":"b","revision":1},{"document_id":"a","revision":1},{"document_id":"b","revision":1}]);
    let before = stores.history();
    let response = context(&request); prepared(&response);
    let sources = &response["result"]["sources"];
    assert!(sources["consolidation"].is_null()); assert_eq!(sources["policies"], request["input"]["policies"]);
    assert_eq!(sources["history"]["through_ordinal"], 0);
    assert_eq!(response["result"]["instructions"], "second\n\nfirst pinned\n\nsecond");
    assert_eq!(before, stores.history());
    request["input"]["policies"][1]["revision"] = json!(99);
    assert_eq!(context(&request)["code"], "source_failed");
    request["input"]["policies"] = json!([]);
    request["config"]["understanding"]["config"]["database_path"] = json!(stores.directory.0.join("absent.sqlite"));
    assert_eq!(context(&request)["code"], "source_failed");
    assert!(!stores.directory.0.join("absent.sqlite").exists());
}

#[test]
#[ignore = "requires explicitly selected independently built State/Understanding/Policy executables"]
fn correct_coverage_and_paginated_subsequent_history() {
    let stores = Stores::new();
    let covered = stores.record("scope", "covered", true);
    stores.record("different", "not in selected scope", true);
    stores.record("scope", "later one", true); stores.record("scope", "later two", true);
    stores.publish(1, covered["id"].as_str());
    let before = stores.history();
    let response = context(&stores.build()); prepared(&response);
    let history = &response["result"]["sources"]["history"];
    assert_eq!(response["result"]["instructions"], "");
    let replay = response["result"]["history"].as_array().unwrap();
    assert_eq!(replay.len(), 4);
    assert!(replay[0]["message"]["content"].as_str().unwrap().starts_with("Historical understanding"));
    assert_eq!(replay[1]["message"]["content"], "later one");
    assert_eq!(replay[2]["message"]["content"], "later two");
    assert_eq!(history["after_ordinal"], 1); assert_eq!(history["through_ordinal"], 3);
    assert_eq!(history["interactions"].as_array().unwrap().iter().map(|r| r["ordinal"].as_u64().unwrap()).collect::<Vec<_>>(), [2,3]);
    assert_eq!(before, stores.history());
    let mut request = stores.build(); request["config"]["max_history_interactions"] = json!(1);
    assert_eq!(context(&request)["code"], "history_limit");
    request = stores.build(); request["config"]["max_source_bytes"] = json!(1);
    assert_eq!(context(&request)["code"], "source_limit");
}

#[test]
#[ignore = "requires explicitly selected independently built State/Understanding/Policy executables"]
fn wrong_scope_stale_ordinal_missing_and_pending_coverage_fail() {
    for case in ["wrong_scope","stale_ordinal","missing","pending"] {
        let stores = Stores::new();
        let boundary = stores.record(if case == "wrong_scope" { "other" } else { "scope" }, "boundary", case != "pending");
        stores.publish(if case == "stale_ordinal" { 2 } else { 1 },
            if case == "missing" { Some("no-such-interaction") } else { boundary["id"].as_str() });
        let response = context(&stores.build());
        assert_eq!(response["outcome"], "failed");
        assert_eq!(response["code"], if ["wrong_scope","missing"].contains(&case) { "source_failed" } else { "coverage_invalid" }, "case {case}");
        assert!(response.get("result").is_none());
    }
    let stores = Stores::new(); stores.publish(0, None);
    let response = context(&stores.build()); prepared(&response);
    assert_eq!(response["result"]["sources"]["consolidation"]["coverage"]["through_ordinal"], 0);
    stores.record("scope", "unsettled", false);
    let response = context(&stores.build()); prepared(&response);
    assert_eq!(response["result"]["replay"]["excluded_interactions"][0]["reason"], "not_completed");
}

#[test]
#[ignore = "requires explicitly selected independently built State/Understanding/Policy executables"]
fn pagination_keeps_original_upper_boundary_during_a_concurrent_append() {
    let stores = Stores::new();
    stores.record("scope", "one", true); stores.record("scope", "two", true);
    let proxy = stores.directory.script("state_proxy.py", r#"
import json, subprocess, sys
state, log = sys.argv[1:]
r = json.loads(sys.stdin.readline())
with open(log, 'a') as f: f.write(json.dumps(r['input'])+'\n')
reply = subprocess.run([state,'invoke'], input=json.dumps(r)+'\n', text=True, capture_output=True, check=True).stdout
if r['operation']=='history_read' and 'through_ordinal' not in r['input']:
    append = dict(r, operation='interaction_record', input={'scope_id':'scope','expected_history_head':json.loads(reply)['result']['through_ordinal'],'input':None,'execution':None,'settlement':{'outcome':'completed','conversation':[{'kind':'message','role':'user','content':'new outside bound'}],'response':None}})
    outcome = json.loads(subprocess.run([state,'invoke'],input=json.dumps(append)+'\n',text=True,capture_output=True,check=True).stdout)
    assert outcome['protocol']=='mrc-component' and 'status' not in outcome
sys.stdout.write(reply)
"#);
    let log = stores.directory.0.join("queries.jsonl");
    let mut request = stores.build();
    request["config"]["state"]["endpoint"] = json!({"command":"/usr/bin/python3","args":[proxy,
        stores.state["endpoint"]["command"],log]});
    let response = context(&request); prepared(&response);
    assert_eq!(response["result"]["sources"]["history"]["through_ordinal"], 2);
    assert_eq!(response["result"]["sources"]["history"]["interactions"].as_array().unwrap().len(), 2);
    let queries: Vec<Value> = std::fs::read_to_string(log).unwrap().lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(queries.len(), 2); assert!(queries[0].get("through_ordinal").is_none());
    assert_eq!(queries[1]["through_ordinal"], 2); assert_eq!(queries[1]["after_ordinal"], 1);
    assert_eq!(stores.history()["through_ordinal"], 3);
}

#[test]
#[ignore = "requires explicitly selected independently built State/Understanding/Policy executables"]
fn canonical_replay_preserves_required_data_and_excludes_incomplete_records() {
    let stores = Stores::new();
    let call = json!({"version":1,"provider":"openai_responses","output":[
        {"type":"reasoning","encrypted_content":"required-opaque","provider_extra":{"a":1}},
        {"type":"function_call","status":"completed","call_id":"c","name":"read","arguments":"{}","namespace":"mrc"}
    ]});
    let final_turn = json!({"version":1,"provider":"openai_responses","output":[
        {"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"final"}],"provider_extra":true}
    ]});
    let conversation = json!([
        {"kind":"message","role":"user","content":"previous prompt"},
        {"kind":"message","role":"developer","content":"expired runtime path hints"},
        {"kind":"reasoning","content":"not replay authority"},
        {"kind":"continuation","provider":"openai_responses","data":call},
        {"kind":"tool_result","call_id":"c","result":{"actual":"result"}},
        {"kind":"continuation","provider":"openai_responses","data":final_turn}
    ]);
    let recorded = query(&stores.state,"mrc-component","interaction_record",json!({"scope_id":"scope","expected_history_head":0,
        "input":{"history":"not copied"},"execution":{"trace_id":"22222222-2222-4222-8222-222222222222"},"settlement":{"outcome":"completed","conversation":conversation,"response":null}}));
    assert_eq!(recorded["protocol"],"mrc-component");
    let before = stores.history();
    let response = context(&stores.build()); prepared(&response);
    assert_eq!(response["trace_id"], "11111111-1111-4111-8111-111111111111");
    assert_eq!(before["entries"][0]["execution"]["trace_id"], "22222222-2222-4222-8222-222222222222");
    let replay = &response["result"]["history"];
    assert!(!serde_json::to_string(replay).unwrap().contains("22222222-2222-4222-8222-222222222222"));
    assert_eq!(replay.as_array().unwrap().len(),5);
    assert_eq!(replay[1]["continuation"]["output"],json!([call["output"][1]])); assert_eq!(replay[2]["output"],json!({"actual":"result"}));
    assert_eq!(replay[3]["continuation"],final_turn);
    assert_eq!(response["result"]["replay"]["excluded_developer_messages"],1);
    assert_eq!(response["result"]["replay"]["excluded_readable_reasoning"],1);
    assert!(!serde_json::to_string(replay).unwrap().contains("expired runtime"));
    assert_eq!(before,stores.history());
    let used=response["result"]["budget"]["used"].as_u64().unwrap();
    let mut r=stores.build(); r["config"]["budget_bytes"]=json!(used);
    prepared(&context(&r)); r["config"]["budget_bytes"]=json!(used-1);
    let limited=context(&r); assert_eq!(limited["outcome"],"limit");
    assert_eq!(limited["code"],"budget_exceeded"); assert!(limited.get("result").is_none());
    let mut duplicate=conversation.clone(); duplicate.as_array_mut().unwrap().push(json!({"kind":"message","role":"assistant","content":"final"}));
    let mut incomplete=conversation.clone(); incomplete.as_array_mut().unwrap().truncate(4);
    for (scope,items,outcome,code) in [("duplicate",duplicate,"completed","history_unsupported"),
        ("incomplete",incomplete,"completed","history_incomplete"),
        ("failed",conversation,"failed","not_completed")] {
        let recorded=query(&stores.state,"mrc-component","interaction_record",json!({"scope_id":scope,"expected_history_head":0,"input":null,"execution":null,
            "settlement":{"outcome":outcome,"conversation":items,"response":null}}));
        assert_eq!(recorded["protocol"],"mrc-component");
        r=stores.build(); r["input"]["scope_id"]=json!(scope);
        let response=context(&r);
        if code == "history_unsupported" {
            assert_eq!(response["code"],code); assert!(response.get("result").is_none());
        } else {
            prepared(&response);
            assert_eq!(response["result"]["history"].as_array().unwrap().len(), 1);
            assert_eq!(response["result"]["replay"]["excluded_interactions"][0]["reason"], code);
        }
    }
}

#[test]
#[ignore = "requires selected built source, Run and Execute executables; synthetic Turn/tool only"]
fn prepared_input_composes_with_built_run_and_execute_without_recording() {
    use std::os::unix::fs::PermissionsExt;
    let stores = Stores::new();
    stores.put("policy", 0, "governing policy");
    let covered = stores.record("scope", "covered conversation", true);
    stores.publish(1, covered["id"].as_str());
    let old_continuation = json!({"version":1,"provider":"openai_responses","output":[
        {"type":"reasoning","encrypted_content":"required-prior-data"},
        {"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"previous answer"}]}
    ]});
    let recorded = query(&stores.state,"mrc-component","interaction_record",json!({"scope_id":"scope","expected_history_head":1,"input":null,
        "execution":null,"settlement":{"outcome":"completed","conversation":[
            {"kind":"message","role":"user","content":"previous question"},
            {"kind":"continuation","provider":"openai_responses","data":old_continuation}
        ],"response":null}}));
    assert_eq!(recorded["protocol"],"mrc-component");
    let before = stores.history();
    let mut r = stores.build();
    r["input"]["policies"] = json!([{"document_id":"policy","revision":1}]);
    let built = context(&r); prepared(&built);
    let expected = stores.directory.0.join("expected.json");
    std::fs::write(&expected, serde_json::to_vec(&built["result"]).unwrap()).unwrap();
    let log = stores.directory.0.join("turn-inputs.jsonl");
    // Public Turn response fixture, not provider emulation or a replacement in
    // Context. Inspect only prepared content/settings; never retain credentials.
    let turn = stores.directory.script("turn.py", r#"
import json, sys
expected, log = sys.argv[1:]
r = json.loads(sys.stdin.readline())
p = json.load(open(expected))
assert r['protocol']=='mrc-component' and r['operation']=='turn' and r['version']==1
assert r['config']['settings']['instructions']==p['instructions']
c = r['input']['context']
assert c[:len(p['history'])]==p['history']
assert [t['name'] for t in r['input']['tools']]==['synthetic']
with open(log, 'a') as f: f.write(json.dumps(c)+'\n')
if len(c)==len(p['history']):
    text, calls = '', [{'id':'new-call','name':'synthetic','arguments':{'value':'fixture'}}]
    output = [{'type':'reasoning','encrypted_content':'required-new-data'},
              {'type':'function_call','status':'completed','call_id':'new-call','name':'synthetic',
               'arguments':'{"value":"fixture"}','namespace':'mrc'}]
else:
    assert len(c)==len(p['history'])+2
    assert c[-2]['type']=='continuation' and c[-2]['continuation']['output'][1]['call_id']=='new-call'
    assert c[-1]['type']=='tool_result' and c[-1]['id']=='new-call'
    assert c[-1]['output']=={'output':{'synthetic':True,'value':'fixture'},'reference':None}
    text, calls = 'synthetic final answer', []
    output = [{'type':'message','role':'assistant','status':'completed','content':[{'type':'output_text','text':text}]}]
reply = {'trace_id':r['trace_id'],'request_id':r['request_id'],'protocol':'mrc-component','version':1,'result':{'result_complete':True,'turn':{
    'text':text,'calls':calls,'continuation':{'version':1,'provider':'openai_responses','output':output}}}}
if 'request_id' in r: reply['request_id']=r['request_id']
print(json.dumps(reply))
"#);
    let tool = stores.directory.script("synthetic-tool", r#"#!/usr/bin/python3
import json, sys
assert sys.argv[1:]==['invoke']
r = json.loads(sys.stdin.readline())
assert r['protocol']=='mrc-component' and r['version']==1 and r['config']=={}
if r['operation']=='describe_tools':
    assert r['input']=={}
    result = {'tools':[{'name':'synthetic','version':1,'description':'Deterministic local fixture',
        'parameters':{'type':'object','properties':{'value':{'type':'string'}},'required':['value'],'additionalProperties':False}}]}
else:
    assert r['operation']=='synthetic' and r['input']=={'value':'fixture'}
    result = {'synthetic':True,'value':'fixture'}
reply = {'trace_id':r['trace_id'],'request_id':r['request_id'],'protocol':'mrc-component','version':1,'result':result}
if 'request_id' in r: reply['request_id']=r['request_id']
print(json.dumps(reply))
"#);
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
    let run = std::env::var("MRC_CONTEXT_TEST_RUN").expect("select built Run");
    let execute = std::env::var("MRC_CONTEXT_TEST_EXECUTE").expect("select built Execute");
    let response = machine(&run, &["invoke".into()], &json!({"trace_id":"11111111-1111-4111-8111-111111111111","protocol":"mrc-component","version":1,"operation":"run",
        "request_id":"synthetic-composition","input":{"history":built["result"]["history"],"items":[]},
        "config":{"include_evidence":true,"credentials":{"type":"snapshot","access_token":"SYNTHETIC-NOT-A-CREDENTIAL","expires_at":4102444800u64},
            "settings":{"model":"synthetic-fixture","instructions":built["result"]["instructions"],"reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"/usr/bin/python3","args":[turn,expected,log]},
            "execute_endpoint":{"command":execute,"args":["invoke"]},"tool_binaries":[tool],
            "max_turns":2,"max_tool_calls":1,"request_timeout_seconds":10,"tool_timeout_seconds":10}}));
    assert!(response.get("result").is_some(),"{response}");
    assert_eq!(response["result"]["texts"],json!(["synthetic final answer"]));
    assert_eq!(response["result"]["turns"],2); assert_eq!(response["result"]["tool_calls_completed"],1);
    let history = response["result"]["evidence"]["history"].as_array().unwrap();
    let prefix = built["result"]["history"].as_array().unwrap();
    assert_eq!(&history[..prefix.len()],prefix); assert_eq!(history.len(),prefix.len()+3);
    assert_eq!(history[prefix.len()+1]["type"],"tool_result");
    assert_eq!(history[prefix.len()+1]["id"],"new-call");
    assert_eq!(history[prefix.len()+1]["output"],json!({"output":{"synthetic":true,"value":"fixture"},"reference":null}));
    assert_eq!(std::fs::read_to_string(log).unwrap().lines().count(),2);
    assert_eq!(before,stores.history()); // Neither Context nor this Run recorded.
}


#[test]
#[ignore = "requires explicitly selected built State/Understanding/Policy/Run/Execute; synthetic Turn"]
fn conversation_projection_composes_with_recording_and_understanding_coverage() {
    let stores = Stores::new();
    stores.put("policy", 0, "selected policy");
    let run = std::env::var("MRC_CONTEXT_TEST_RUN").expect("select built Run");
    let execute = std::env::var("MRC_CONTEXT_TEST_EXECUTE").expect("select built Execute");
    let turn = stores.directory.script("conversation-turn.py", r#"
import json, sys
r=json.loads(sys.stdin.readline())
assert r['config']['settings']['instructions']=='runtime instructions\n\nselected policy\n\n# Goal instructions\n\nfixed goal'
assert r['input']['tools']==[]
assert r['config'].get('output_mode','single')=='single'
text='confirmed answer'
output=[{'type':'reasoning','encrypted_content':'opaque-execution-sentinel'},
        {'type':'message','role':'assistant','status':'completed','content':[{'type':'output_text','text':text}]}]
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],
    result=dict(result_complete=True,turn=dict(text=text,calls=[],continuation=dict(version=1,provider='openai_responses',output=output))))))
"#);
    let mut build = stores.build();
    build["config"].as_object_mut().unwrap().remove("history_projection"); // Declared conversation default.
    build["input"]["additional_instructions"] = json!("fixed goal");
    build["input"]["instructions"] = json!("runtime instructions");
    build["input"]["policies"] = json!([{"document_id":"policy","revision":1}]);
    build["input"]["prompt"] = json!("first question");
    let first = context(&build);
    assert_eq!(first["result"]["replay"]["projection"], "conversation_v1");
    let history = first["result"]["history"].as_array().unwrap();
    let result = machine(&run, &["invoke".into()], &json!({"trace_id":build["trace_id"],"protocol":"mrc-component","version":1,"operation":"run",
        "input":{"history":&history[..history.len()-1],"items":[history.last().unwrap()]},
        "config":{"credentials":{"type":"snapshot","access_token":"credential-not-retained","expires_at":4102444800u64},
            "settings":{"model":"synthetic","instructions":first["result"]["instructions"],"reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"/usr/bin/python3","args":[turn]},
            "execute_endpoint":{"command":execute,"args":["invoke"]},"tool_binaries":[],
            "recording":{"state_endpoint":stores.state["endpoint"],"database_path":stores.state["config"]["database_path"],
                "scope":{"type":"scoped","scope_id":"scope","expected_history_head":0}},"max_turns":1}}));
    assert_eq!(result["result"]["recording"]["settlement_confirmed"],true,"{result}");
    let recorded = stores.history();
    let entry = &recorded["entries"][0];
    assert_eq!(entry["response"]["summary"]["status"],"final");
    assert!(!entry.to_string().contains("opaque-execution-sentinel"));
    assert!(!entry.to_string().contains("credential-not-retained"));
    build["input"]["prompt"] = json!("second question");
    let second = context(&build);
    assert_eq!(second["result"]["history"],json!([
        {"type":"message","message":{"role":"user","content":"first question"}},
        {"type":"message","message":{"role":"assistant","content":"confirmed answer"}},
        {"type":"message","message":{"role":"user","content":"second question"}}
    ]));
    assert_eq!(second["result"]["sources"]["history"]["through_ordinal"],1);
    assert!(!second.to_string().contains("opaque-execution-sentinel"));
    assert_eq!(recorded,stores.history());
    stores.publish(1,entry["id"].as_str());
    let failed = query(&stores.state,"mrc-component","interaction_record",json!({"scope_id":"scope","expected_history_head":1,
        "input":[{"type":"message","message":{"role":"user","content":"requirement from failed attempt"}}],"execution":null,
        "settlement":{"outcome":"failed","conversation":[],"response":null}}));
    assert!(failed.get("result").is_some(),"{failed}");
    let pending = query(&stores.state,"mrc-component","interaction_record",json!({"scope_id":"scope","expected_history_head":2,
        "input":[{"type":"message","message":{"role":"user","content":"pending input"}}],"execution":null}));
    assert!(pending.get("result").is_some(),"{pending}");
    let before = stores.history();
    let tail = context(&build);
    let history = tail["result"]["history"].as_array().unwrap();
    assert!(history[0]["message"]["content"].as_str().unwrap().contains("revisable understanding"));
    assert_eq!(history[1]["message"]["content"],"requirement from failed attempt");
    assert!(history[2]["message"]["content"].as_str().unwrap().contains("failed"));
    assert_eq!(history[3]["message"]["content"],"second question");
    assert_eq!(history.len(),4);
    assert_eq!(tail["result"]["sources"]["history"]["after_ordinal"],1);
    assert_eq!(tail["result"]["sources"]["history"]["through_ordinal"],3);
    assert_eq!(tail["result"]["replay"]["excluded_interactions"],json!([{"id":pending["result"]["interaction"]["id"],"reason":"not_completed"}]));
    assert_eq!(before,stores.history());
}

#[test]
fn context_rejects_the_removed_effectful_operation() {
 let d=Directory::new();let source=source("/missing",vec![],&d.0.join("unused.sqlite"));
 let mut request=request(&source);request["operation"]=json!("consolidate");
 let result=context(&request);assert_eq!(result["code"],"input_invalid");
}
