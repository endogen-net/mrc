use mrc_flow::{
    driver::{Dependencies, Outcome, execute},
    run_endpoint::{Credentials, Endpoint},
    template::Template,
};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

fn template(root: Value) -> Template {
    serde_json::from_value(json!({"version":1,"id":"test","root":root})).unwrap()
}
fn operation(id: &str, request: Value) -> Value {
    json!({"kind":"operation","id":id,"op":"run","request":request})
}
fn literal(value: Value) -> Value {
    json!({"type":"literal","value":value})
}
fn sequence(steps: Vec<Value>) -> Value {
    json!({"kind":"sequence","id":"root","steps":steps})
}
fn endpoint(status: &str, uncertain: bool) -> Endpoint {
    let mut record=json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"test","facts_version":1,"facts":{},"disposition":"terminal","trace_id":"12345678-1234-4234-8234-123456789abc","timestamp_ms":1,"component":"mrc-run","level":"error","outcome":status,"code":"provider_failed","message":"Failure"});
    if uncertain {record["settlement"]=json!("uncertain");}
    let script=format!("import json,sys\nr=json.load(sys.stdin)\nv={{'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{{'result_complete':{},'run_id':'00000000000000000000000000000000','texts':[str(r.get('marker','answer'))],'turns':1,'tool_calls_completed':0,'error_details':{{'next':{{'config':{{}},'marker':'continued'}}}}}}}}\nprint(json.dumps(v))\n{}", if status=="final" {"True"}else{"False"}, if status=="final" {String::new()}else{format!("e=json.loads({:?});e['request_id']=r['request_id'];print(json.dumps(e),file=sys.stderr)\nsys.exit(1)",record.to_string())});
    Endpoint {ssh:None, command:"/usr/bin/python3".into(),args:vec!["-c".into(),script]}
}
async fn run(
    template: &Template,
    endpoint: &Endpoint,
    bindings: Map<String, Value>,
) -> mrc_flow::driver::Execution {
    execute(
        template,
        &bindings,
        Dependencies { output_targets:&[], trace_id:"12345678-1234-4234-8234-123456789abc".parse().unwrap(),
            run_endpoint: Some(endpoint),
            credentials: Some(&Credentials {
                access_token: "secret-test-token".into(),
                expires_at: 9999999999,
            }),
        },
        &CancellationToken::new(),
    )
    .await
    .unwrap()
}
#[tokio::test]
async fn sequence_passes_outputs_and_does_not_expose_credentials() {
    let t = template(sequence(vec![
        operation("first", literal(json!({"config":{},"marker":"first"}))),
        operation(
            "second",
            json!({"type":"select","from":{"type":"output","operation":"first","slot":"result"},"path":["result","error_details","next"]}),
        ),
    ]));
    let result = run(&t, &endpoint("final", false), Map::new()).await;
    assert_eq!(result.outcome, Outcome::Completed);
    assert_eq!((result.operations_completed, result.invocations), (2, 2));
    assert_eq!(
        result.outputs["first"]["result"]["result"]["texts"],
        json!(["first"])
    );
    assert_eq!(result.outputs.len(), 2);
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains("secret-test-token")
    );
}
#[tokio::test]
async fn branch_and_iterations_isolate_outputs() {
    let t = template(sequence(vec![
        operation("outer", literal(json!({"config":{}}))),
        json!({"kind":"branch","id":"choose","test":{"kind":"eq","left":literal(json!(1)),"right":literal(json!(1))},
            "then":operation("selected", json!({"type":"select","from":{"type":"output","operation":"outer","slot":"result"},"path":["result","error_details","next"]})),
            "else":{"kind":"stop","id":"unselected","outcome":"failed","reason":"wrongBranch"}}),
        json!({"kind":"forEach","id":"each","items":literal(json!([{"config":{},"marker":"a"},{"config":{},"marker":"b"}])),"body":operation("inner",json!({"type":"item","path":[]}))}),
        operation(
            "last",
            json!({"type":"select","from":{"type":"output","operation":"outer","slot":"result"},"path":["result","error_details","next"]}),
        ),
    ]));
    let result = run(&t, &endpoint("final", false), Map::new()).await;
    assert_eq!(result.outcome, Outcome::Completed);
    assert_eq!(result.operations_completed, 5);
    assert_eq!(
        result
            .outputs
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["last", "outer"]
    );
}
#[tokio::test]
async fn stop_ends_entire_flow_and_preserves_completed_outputs() {
    let t = template(sequence(vec![
        operation("before", literal(json!({"config":{}}))),
        json!({"kind":"forEach","id":"each","items":literal(json!([1,2])),"body":{"kind":"stop","id":"halt","outcome":"blocked","reason":"needsInput"}}),
        operation("after", literal(json!({"config":{}}))),
    ]));
    let result = run(&t, &endpoint("final", false), Map::new()).await;
    assert_eq!(result.outcome, Outcome::Blocked);
    assert_eq!(result.invocations, 1);
    assert_eq!(result.error.unwrap().code, "needsInput");
    assert_eq!(result.outputs.len(), 1);
}
#[tokio::test]
async fn nonfinal_and_malformed_dependencies_stop_without_successful_slot() {
    let t = template(sequence(vec![
        operation("first", literal(json!({"config":{}}))),
        operation("later", literal(json!({"config":{}}))),
    ]));
    for (status, expected) in [
        ("failed", Outcome::Failed),
        ("limit", Outcome::Limit),
        ("cancelled", Outcome::Cancelled),
    ] {
        let result = run(&t, &endpoint(status, status == "failed"), Map::new()).await;
        assert_eq!(result.outcome, expected);
        assert_eq!((result.operations_completed, result.invocations), (0, 1));
        assert_eq!(result.effects_uncertain, status == "failed");
        assert!(result.outputs.is_empty());
    }
    let bad = Endpoint {
        ssh:None, command: "/bin/sh".into(),
        args: vec!["-c".into(), "cat >/dev/null; printf '{}'".into()],
    };
    let result = run(&t, &bad, Map::new()).await;
    assert_eq!(result.error.unwrap().code, "run_protocol_failed");
    assert!(result.effects_uncertain);
    assert_eq!(result.invocations, 1);
}
#[tokio::test]
async fn validation_and_missing_configuration_fail_before_execution() {
    let t = template(operation("run", literal(json!({"config":{}}))));
    let none = || Dependencies { output_targets:&[], trace_id:"12345678-1234-4234-8234-123456789abc".parse().unwrap(),
        run_endpoint: None,
        credentials: None,
    };
    assert_eq!(
        execute(&t, &Map::new(), none(), &CancellationToken::new())
            .await
            .unwrap_err()
            .0,
        "run_endpoint_missing"
    );
    let invalid = template(operation(
        "run",
        json!({"type":"output","operation":"unknown","slot":"result"}),
    ));
    assert_eq!(
        execute(&invalid, &Map::new(), none(), &CancellationToken::new())
            .await
            .unwrap_err()
            .0,
        "output_unavailable"
    );
    let empty = template(sequence(vec![]));
    assert_eq!(
        execute(&empty, &Map::new(), none(), &CancellationToken::new())
            .await
            .unwrap()
            .outcome,
        Outcome::Completed
    );
}
#[tokio::test]
async fn cancellation_prevents_invocation_and_runtime_errors_are_plain() {
    let t = template(operation("run", literal(json!({"config":{}}))));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = execute(
        &t,
        &Map::new(),
        Dependencies { output_targets:&[], trace_id:"12345678-1234-4234-8234-123456789abc".parse().unwrap(),
            run_endpoint: Some(&endpoint("final", false)),
            credentials: Some(&Credentials {
                access_token: "test".into(),
                expires_at: 1,
            }),
        },
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, Outcome::Cancelled);
    assert_eq!(result.invocations, 0);
    assert!(!result.effects_uncertain);
    let t = template(operation("run", literal(json!([]))));
    let result = run(&t, &endpoint("final", false), Map::new()).await;
    assert_eq!(result.error.unwrap().code, "run_request_not_object");
    assert_eq!(result.invocations, 0);
}
#[tokio::test]
async fn resolved_iteration_bound_fails_before_body() {
    let t = template(
        json!({"kind":"forEach","id":"each","items":literal(json!(vec![Value::Null; 101])),"body":operation("run",literal(json!({"config":{}})))}),
    );
    let result = run(&t, &endpoint("final", false), Map::new()).await;
    assert_eq!(result.outcome, Outcome::Limit);
    assert_eq!(result.invocations, 0);
}
#[tokio::test]
async fn invocation_bound_stops_nested_iteration() {
    let t = template(
        json!({"kind":"forEach","id":"outer","items":literal(json!([1,2,3])),"body":{
            "kind":"forEach","id":"inner","items":literal(json!(vec![0;100])),"body":operation("run",literal(json!({"config":{}})))
        }}),
    );
    let ep=endpoint("final",false);
    let result = run(&t, &ep, Map::new()).await;
    assert_eq!(result.outcome, Outcome::Limit);
    assert_eq!(result.error.unwrap().code, "invocation_limit");
    assert_eq!(
        (result.invocations, result.operations_completed),
        (256, 256)
    );
}
