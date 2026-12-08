use mrc_discovery_protocol::interfaces::tool_runtime::{Operation, Request};
use serde_json::{Value, json};

fn request() -> Value {
    let endpoint=json!({"command":"/bin/component","args":["invoke"]});
    json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-4000-8000-000000000001",
        "operation":"runtime_consolidate_goal","input":{"goal":{"name":"/projects/test"}},
        "config":{"host_socket_path":"/tmp/host.sock","broker_socket_path":"/tmp/broker.sock",
            "submit_endpoint":endpoint,"runtime_directory":"/tmp/profiles",
            "actor_id":"test-model","submission":{"setup_endpoint":endpoint,"auth_endpoint":endpoint,"consolidate_endpoint":endpoint}}})
}
fn configured_request() -> Value {
    let mut req=request();
    req["config"]["goals"]=json!({"endpoint":req["config"]["submit_endpoint"],"config":{}});
    req
}

#[test]
fn requires_explicit_goal_and_configured_binding() {
    assert!(Request::parse(request(),true).is_err());
    let mut req=configured_request();
    assert!(matches!(Request::parse(req.clone(),true).unwrap().operation,Operation::ConsolidateGoal(..)));
    for input in [json!({}),json!({"goal":{"id":""}}),json!({"goal":{"name":"/projects/test"},"prompt":"consolidate"})] {
        req["input"]=input;
        assert!(Request::parse(req.clone(),true).is_err());
    }
}

#[test]
fn tool_and_client_accept_same_consolidation_contract() {
    let mut req=configured_request();
    req["config"]=json!({"runtime":req["config"],"runtime_gate":{"adapter_binary":"/bin/runtime-invoke","socket_path":"/tmp/gate.sock"}});
    assert!(matches!(Request::parse(req,false).unwrap().operation,Operation::ConsolidateGoal(..)));
}

#[test]
fn discovery_exposes_structured_goal_and_precise_admission_semantics() {
    for client in [false,true] {
        let definitions=Operation::schema_definitions(client);
        let (_,input,_,description)=definitions.iter().find(|(name,_,_,_)|*name=="runtime_consolidate_goal").unwrap();
        assert!(input["properties"].get("goal").is_some());
        assert!(input["properties"].get("prompt").is_none());
        assert!(description.contains("not consolidation completion"));
        assert!(description.contains("Never retry uncertain admission"));
    }
}
