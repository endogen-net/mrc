use mrc_discovery_protocol::{codec, component, interfaces::mailbox};
use mrc_wire_session::{run, submit};
use serde_json::{Value,json};

fn request()->Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"run",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},
        "config":{"credentials":{"type":"snapshot","access_token":"synthetic","expires_at":0},
            "settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"/not-present/turn","args":["invoke"]},
            "execute_endpoint":{"command":"/not-present/execute","args":["invoke"]}}})
}
fn binding()->Value {json!({"socket_path":"/selected/mailbox.sock","invocation_id":"550e8400-e29b-41d4-a716-446655440000"})}
fn common(v:&Value)->bool {codec::decode::<component::Request<Value,Value>>(&serde_json::to_vec(v).unwrap(),65536).is_ok()}
fn owner(v:&Value)->bool {codec::decode::<run::Invocation>(&serde_json::to_vec(v).unwrap(),65536).is_ok()}

#[test]
fn optional_common_binding_round_trips_without_a_host_or_session() {
    let mut r=request();assert!(common(&r)&&owner(&r));
    let schema=jsonschema::validator_for(&run::request_schema()).unwrap();
    r["mailbox"]=binding();assert!(common(&r)&&owner(&r)&&schema.is_valid(&r));
    let decoded:run::Invocation=codec::decode(&serde_json::to_vec(&r).unwrap(),65536).unwrap();
    assert!(decoded.as_inner().mailbox.as_ref().unwrap().session_id.is_none());
    let roundtrip=codec::encode(&decoded,65536).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&roundtrip).unwrap()["mailbox"],binding());
}

#[test]
fn invalid_or_mismatched_bindings_never_become_an_implicit_target() {
    for b in [Value::Null,json!({}),json!({"socket_path":"relative","invocation_id":binding()["invocation_id"]}),
              json!({"socket_path":"/selected/mailbox.sock","invocation_id":"660e8400-e29b-41d4-a716-446655440000"}),
              json!({"socket_path":"/selected/mailbox.sock","invocation_id":binding()["invocation_id"],"session_id":""}),
              json!({"socket_path":"/selected/mailbox.sock","invocation_id":binding()["invocation_id"],"unknown":true})] {
        let mut r=request();r["mailbox"]=b;
        assert!(!common(&r)&&!owner(&r),"{r}");
    }
    let mut r=request();r["mailbox"]=binding();r["mailbox"]["invocation_id"]=json!("550E8400-E29B-41D4-A716-446655440000");
    assert!(common(&r)&&owner(&r),"UUID identity is not spelling equality");
}

#[test]
fn superseded_owner_control_is_rejected_not_migrated() {
    let mut r=request();r["config"]["control"]=binding();
    assert!(!owner(&r));
    let config=json!({"setup_endpoint":{"command":"/setup","args":[]},"auth_endpoint":{"command":"/auth","args":[]},
                      "consolidate_endpoint":{"command":"/consolidate","args":[]},"control":binding()});
    assert!(serde_json::from_value::<submit::Config>(config).is_err());
    assert!(serde_json::from_value::<mailbox::Binding>(binding()).is_ok());
}
