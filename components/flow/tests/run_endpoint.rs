use mrc_flow::run_endpoint::{Credentials, Endpoint, Outcome, invoke};
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;
#[path="../../../tests/verification/test-support/error_isolation.rs"]
mod error_isolation;

fn credentials() -> Credentials {
    Credentials {
        access_token: "transient-test-token".into(),
        expires_at: 9999999999,
    }
}
fn reply(status:&str,_uncertain:bool)->Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","result":{"result_complete":status=="final","run_id":"00000000000000000000000000000000","texts":["answer"],"turns":1,"tool_calls_completed":0}})
}
fn fixture(output:&Value,exit:i32)->Endpoint {fixture_reports(output,exit,&[])}
fn fixture_reports(output:&Value,exit:i32,reports:&[Value])->Endpoint {
    Endpoint {ssh:None,command:"/usr/bin/python3".into(),args:vec!["-c".into(),
        "import json,sys\nr=json.load(sys.stdin)\np=json.loads(sys.argv[1]); p['request_id']=r['request_id']\nfor report in json.loads(sys.argv[3]):\n report['request_id']=r['request_id']; print(json.dumps(report),file=sys.stderr)\nprint(json.dumps(p));sys.exit(int(sys.argv[2]))".into(),output.to_string(),exit.to_string(),serde_json::to_string(reports).unwrap()]}
}
fn failure_fixture(output:&Value,status:&str,uncertain:bool)->Endpoint {
    let mut record=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","trace_id":"12345678-1234-4234-8234-123456789abc","timestamp_ms":1,"component":"mrc-run","level":"error","outcome":status,"code":"provider_failed","message":"Failed"});
    if uncertain {record["settlement"]=json!("uncertain");}
    fixture_reports(output,1,&[record])
}
#[tokio::test]
async fn final_and_nonfinal_results() {
    if error_isolation::without_inherited_retention("final_and_nonfinal_results") {return;}
    for (status, code, expected) in [
        ("final", 0, Outcome::Final),
        ("failed", 1, Outcome::Failed),
        ("cancelled", 1, Outcome::Cancelled),
        ("limit", 1, Outcome::Limit),
    ] {
        let endpoint=if code==0 {fixture(&reply(status,false),code)}else{failure_fixture(&reply(status,false),status,status=="failed")};
        let result = invoke(
            &endpoint,
            &json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{}}),
            &credentials(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.outcome, expected);
        assert_eq!(result.effects_uncertain, status == "failed");
    }
}
#[tokio::test]
async fn rejects_malformed_and_inconsistent_replies() {
    if error_isolation::without_inherited_retention("rejects_malformed_and_inconsistent_replies") {return;}
    for (value, code) in [
        (json!({}), 0),
        (reply("final", false), 1),
        (reply("final", false), 3),
    ] {
        let error = invoke(
            &fixture(&value, code),
            &json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{}}),
            &credentials(),
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error.code, "run_protocol_failed");
        assert!(error.effects_uncertain);
    }
}
#[tokio::test]
async fn credentials_are_transient_and_request_validation_precedes_spawn() {
    if error_isolation::without_inherited_retention("credentials_are_transient_and_request_validation_precedes_spawn") {return;}
    let missing = Endpoint {
        ssh:None, command: "/not-an-installed-run".into(),
        args: vec![],
    };
    for request in [json!([]), json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{"credentials":{}}})] {
        let error = invoke(
            &missing,
            &request,
            &credentials(),
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error.code, "run_request_invalid");
        assert!(!error.effects_uncertain);
    }
    let error = invoke(
        &missing,
        &json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{}}),
        &credentials(),
        &CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.code, "endpoint_spawn_failed");
    assert!(!error.effects_uncertain);
}
#[tokio::test]
async fn large_input_does_not_deadlock_output_and_stderr_is_not_a_result() {
    if error_isolation::without_inherited_retention("large_input_does_not_deadlock_output_and_stderr_is_not_a_result") {return;}
    let output = reply("final", false);
    let warning=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"observation","timestamp_ms":1,"component":"mrc-run","level":"warning","code":"dependency_warning","message":"Material warning"});
    let mut endpoint=fixture_reports(&output,0,&[warning.clone()]);
    // Enough nonterminal reports before reading stdin to fill the stderr pipe.
    // The owner must drain while its large input is still being transferred.
    endpoint.args[1]=format!("import json,sys\nfor _ in range(1000):\n w=json.loads({:?});w['report_id']=str(__import__('uuid').uuid4());print(json.dumps(w),file=sys.stderr,flush=True)\n{}",warning.to_string(),endpoint.args[1]);
    let request = json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{},"prepared": "x".repeat(256 * 1024)});
    let result = invoke(
        &endpoint,
        &request,
        &credentials(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.result["result"],output["result"]);assert!(result.result["request_id"].as_str().is_some_and(|id|mrc_discovery_protocol::report::uuid(id).is_ok()));
    assert!(request["config"].get("credentials").is_none());
}
#[tokio::test]
async fn cancellation_stops_owned_child() {
    if error_isolation::without_inherited_retention("cancellation_stops_owned_child") {return;}
    let endpoint = Endpoint {
        ssh:None, command: "/bin/sh".into(),
        args: vec!["-c".into(), "exec sleep 30".into()],
    };
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        trigger.cancel();
    });
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        invoke(&endpoint, &json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{}}), &credentials(), &cancel),
    )
    .await
    .unwrap()
    .err()
    .unwrap();
    assert_eq!(error.code, "cancelled");
    assert!(error.effects_uncertain);
}
#[tokio::test]
#[ignore = "requires explicit MRC_FLOW_TEST_RUN; no sibling builds"]
async fn built_run_accepts_exchange_and_owns_prepared_request_validation() {
    if error_isolation::without_inherited_retention("built_run_accepts_exchange_and_owns_prepared_request_validation") {return;}
    let command = PathBuf::from(std::env::var("MRC_FLOW_TEST_RUN")
        .expect("select an independently built Run executable"));
    assert!(command.is_absolute() && command.is_file());
    let endpoint = Endpoint {
        ssh:None, command: command.clone(),
        args: vec!["invoke".into()],
    };
    // Deliberately incomplete: Run must return its own structured setup failure.
    let result = invoke(
        &endpoint,
        &json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run","input":{},"config":{}}),
        &credentials(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, Outcome::Failed);
    assert!(!result.effects_uncertain);
    assert!(result.result.is_null());
    assert!(!result.result.to_string().contains("transient-test-token"));

    // Real Flow adapter -> built Run -> protocol-speaking Turn fixture.
    // No model network access or Run implementation imports.
    let turn = r#"import json,sys
r=json.loads(sys.stdin.buffer.readline())
assert r['operation']=='turn' and r['protocol']=='mrc-component'
assert r['config']['credentials']['access_token']=='transient-test-token'
assert r['input']['context'][0]['message']['content']=='hello'
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text='answer',calls=[],continuation={'version':1,'provider':'openai_responses','output':[{'type':'message','role':'assistant','content':[{'type':'output_text','text':'answer'}],'status':'completed'}]})))))
"#;
    let request = json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},
        "config":{"settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"/usr/bin/python3","args":["-c",turn]},
            "execute_endpoint":{"command":"/not-used-without-tools","args":[]},
            "tool_binaries":[]}});
    let result = invoke(
        &endpoint,
        &request,
        &credentials(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, Outcome::Final);
    assert!(!result.effects_uncertain);
    assert_eq!(result.result["result"]["texts"], json!(["answer"]));
    assert_eq!(result.result["result"]["turns"], 1);
    assert!(!result.result.to_string().contains("transient-test-token"));
    assert!(request["config"].get("credentials").is_none());
}

#[tokio::test]
async fn sends_exact_prepared_request_plus_credentials() {
    if error_isolation::without_inherited_retention("sends_exact_prepared_request_plus_credentials") {return;}
    let output = reply("final", false);
    let endpoint = Endpoint {
        ssh:None, command: "/usr/bin/python3".into(),
        args: vec![
            "-c".into(),
            format!(
                "import json,sys\nr=json.load(sys.stdin)\nrequest_id=r.pop('request_id');assert __import__('uuid').UUID(request_id)\nassert r == {{'protocol':'mrc-component','version':1,'trace_id':'12345678-1234-4234-8234-123456789abc','operation':'run','input':{{'history':[],'items':[]}},'config':{{'credentials':{{'type':'snapshot','access_token':'transient-test-token','expires_at':9999999999}}}}}}\np=json.loads({:?});p['request_id']=request_id;print(json.dumps(p))",
                output.to_string()
            ),
        ],
    };
    let request = json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run","input":{"history":[],"items":[]},"config":{}});
    let result = invoke(
        &endpoint,
        &request,
        &credentials(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.result["result"],output["result"]);assert!(result.result["request_id"].as_str().is_some_and(|id|mrc_discovery_protocol::report::uuid(id).is_ok()));
    assert!(request["config"].get("credentials").is_none());
}

#[tokio::test]
async fn rejects_incomplete_multiple_and_oversized_response_frames() {
    if error_isolation::without_inherited_retention("rejects_incomplete_multiple_and_oversized_response_frames") {return;}
    let response = reply("final", false).to_string();
    for expression in [
        "reply",
        "reply+'\\n\\n'",
        "reply+'\\n'+reply+'\\n'",
        "reply+' '*(32*1024*1024)+'\\n'",
    ] {
        let endpoint = Endpoint {
            ssh:None, command: "/usr/bin/python3".into(),
            args: vec![
                "-c".into(),
                format!(
                    "import sys\nsys.stdin.buffer.readline()\nreply={response:?}\nsys.stdout.write({expression})"
                ),
            ],
        };
        let error = invoke(
            &endpoint,
            &json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{}}),
            &credentials(),
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert!(matches!(
            error.code,
            "run_protocol_failed" | "endpoint_io_failed"
        ));
        assert!(error.effects_uncertain);
    }
}
#[tokio::test]
async fn rejects_unstructured_stderr_and_wrong_exit_outcome_pairing() {
    if error_isolation::without_inherited_retention("rejects_unstructured_stderr_and_wrong_exit_outcome_pairing") {return;}
    let endpoint=Endpoint {ssh:None, command:"/bin/sh".into(),args:vec!["-c".into(),format!("cat >/dev/null; printf '%s\n' '{}'; printf 'PRIVATE-DIAGNOSTIC' >&2",reply("final",false))]};
    assert_eq!(invoke(&endpoint,&json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{}}),&credentials(),&CancellationToken::new()).await.err().unwrap().code,"run_protocol_failed");
    for (exit,outcome) in [(1,"rejected"),(2,"failed"),(3,"limit")] {
        let record=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","trace_id":"12345678-1234-4234-8234-123456789abc","timestamp_ms":1,"component":"mrc-run","level":"error","code":"provider_failed","message":"Failure","outcome":outcome});
        let endpoint=fixture_reports(&reply("failed",false),exit,&[record]);
        assert_eq!(invoke(&endpoint,&json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{}}),&credentials(),&CancellationToken::new()).await.err().unwrap().code,"run_protocol_failed");
    }
}

#[tokio::test]
async fn settled_incomplete_product_is_not_a_protocol_failure_or_a_final_answer() {
    if error_isolation::without_inherited_retention("settled_incomplete_product_is_not_a_protocol_failure_or_a_final_answer") {return;}
    let output=reply("failed",false);
    let result=invoke(&fixture(&output,0),
        &json!({"trace_id":"12345678-1234-4234-8234-123456789abc","config":{}}),
        &credentials(),&CancellationToken::new()).await.unwrap();
    assert_eq!(result.outcome,Outcome::Failed);
    assert!(!result.effects_uncertain);
    assert_eq!(result.result["result"],output["result"]);
}
