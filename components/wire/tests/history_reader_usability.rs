use mrc_discovery_protocol::interfaces::run;
use serde_json::{json,Value};

fn request()->Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run",
        "input":{"history":[],"items":[],"history_window":{"reader":"state_history_read","binary":"/nonexistent/tool-state","stats":{"recent":{"items":0,"limit":16,"bytes":0},"notes":{"items":0,"limit":128,"bytes":0}}}},
        "config":{"credentials":{"type":"snapshot","access_token":"synthetic","expires_at":0},
            "settings":{"model":"test","instructions":"","reasoning_effort":"low","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"/nonexistent/turn"},"execute_endpoint":{"command":"/nonexistent/execute"}}})
}
#[test]
fn window_requires_a_callable_reader_before_dependencies_are_contacted() {
    for choice in [json!("none"),json!({"allowed":{"mode":"auto","tools":["other"]}}),json!({"function":"other"})] {
        let mut value=request(); value["config"]["settings"]["tool_choice"]=choice;
        assert_eq!(run::normalize(&mut value).unwrap_err().code,"history_reader_unusable");
    }
    let mut value=request();value["config"]["max_tool_calls"]=json!(0);
    assert_eq!(run::normalize(&mut value).unwrap_err().code,"history_reader_unusable");
    let mut value=request();value["config"]["max_turns"]=json!(1);
    assert_eq!(run::normalize(&mut value).unwrap_err().code,"history_reader_unusable");
}
#[test]
fn callable_reader_and_non_windowed_tool_free_runs_remain_valid() {
    for choice in [Value::Null,json!("auto"),json!("required"),json!({"function":"state_history_read"}),json!({"allowed":{"mode":"auto","tools":["other","state_history_read"]}})] {
        let mut value=request();
        if !choice.is_null() {value["config"]["settings"]["tool_choice"]=choice;}
        value["config"]["max_tool_calls"]=json!(1);
        value["config"]["max_turns"]=json!(2);
        run::normalize(&mut value).unwrap();
    }
    let mut value=request();value["input"].as_object_mut().unwrap().remove("history_window");
    value["config"]["max_tool_calls"]=json!(0);value["config"]["settings"]["tool_choice"]=json!("none");
    value["config"]["max_turns"]=json!(1);
    run::normalize(&mut value).unwrap();
}
