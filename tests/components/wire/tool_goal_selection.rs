use mrc_wire_session::goal;
use mrc_wire_management::tool_goal;
use serde_json::{Value, json};

fn request(input: Value, current: Option<Value>) -> Value {
    let mut config = json!({
        "runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},
        "goal":{"database_path":"/goals.sqlite"}
    });
    if let Some(current) = current {
        config["goal"]["current_goal"] = current;
    }
    json!({
        "protocol":"mrc-component", "version":1,
        "trace_id":"12345678-1234-4234-8234-123456789abc",
        "operation":"goal_get", "input":input, "config":config
    })
}

#[test]
fn missing_goal_requires_explicit_selection_not_an_empty_retry() {
    assert!(tool_goal::Request::parse(request(json!({}), None)).is_err());
    let parsed = tool_goal::Request::parse(request(json!({"goal":{"id":"known"}}), None)).unwrap();
    let tool_goal::Operation::Goal(goal::Operation::GoalGet { goal }, _) = parsed.operation else {
        panic!("expected Goal get");
    };
    assert_eq!(serde_json::to_value(goal).unwrap(), json!({"id":"known"}));
}

#[test]
fn explicit_goal_overrides_a_trusted_default() {
    let parsed = tool_goal::Request::parse(request(
        json!({"goal":{"id":"explicit"}}), Some(json!({"id":"default"}))
    )).unwrap();
    let tool_goal::Operation::Goal(goal::Operation::GoalGet { goal }, _) = parsed.operation else {
        panic!("expected Goal get");
    };
    assert_eq!(serde_json::to_value(goal).unwrap(), json!({"id":"explicit"}));
    assert!(tool_goal::Request::parse(request(json!({}), Some(json!({"id":"default"})))).is_ok());
}

#[test]
fn discovery_explains_selection_and_host_identity() {
    let definitions = tool_goal::Operation::schema_definitions();
    let get = definitions.iter().find(|d| d.0 == "goal_get").unwrap().3;
    assert!(get.contains("goal:{id:...}"));
    assert!(get.contains("rather than repeating an empty call"));
    let list = definitions.iter().find(|d| d.0 == "goal_list").unwrap().3;
    assert!(list.contains("stored host identity"));
}
