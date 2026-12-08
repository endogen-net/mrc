use mrc_tool_runtime::dependency::Call;
use protocol::interfaces::tool_runtime::{Request, RuntimeResult};
use serde_json::{Value, json};

fn call() -> Call {
    let endpoint=json!({"command":"/bin/component","args":["invoke"]});
    let tools=json!({"type":"snapshot","definition":{"tool_binaries":[],"tool_config":{}}});
    let runtime=json!({"host_socket_path":"/tmp/host.sock","broker_socket_path":"/tmp/broker.sock","submit_endpoint":endpoint,
        "submission":{"setup_endpoint":endpoint,"auth_endpoint":endpoint,"consolidate_endpoint":endpoint},
        "runtime_directory":"/tmp/profiles","tools":tools,"actor_id":"trusted-model",
        "goals":{"endpoint":endpoint,"config":{}}});
    let req=Request::parse(json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
        "request_id":"consolidation-call","operation":"runtime_consolidate_goal","input":{"goal":{"name":"/test"}},
        "config":{"runtime":runtime,"runtime_gate":{"adapter_binary":"/bin/runtime-invoke","socket_path":"/tmp/gate.sock"}}}),false).unwrap();
    Call::prepare(req.trace_id,req.operation,req.request_id,&[]).unwrap()
}

#[test]
fn consolidation_uses_existing_runtime_gate_and_stable_admission_identity() {
    let call=call();
    let gate:Value=serde_json::from_slice(&call.gate.as_ref().unwrap().request).unwrap();
    assert_eq!(gate["call"]["target"],"runtime");
    let request=&gate["call"]["request"];
    assert_eq!(request["operation"],"runtime_consolidate_goal");
    assert_eq!(request["input"],json!({"goal":{"name":"/test"}}));
    assert!(request["config"].get("runtime_gate").is_none());
    Request::parse(request.clone(),true).unwrap();
    assert!(call.may_write());
    assert_eq!(call.invocation_id(),self::call().invocation_id());
    let mut incomplete=json!({"status":"failed"});
    call.preserve_recovery(&mut incomplete);
    assert_eq!(incomplete["result"]["invocation_id"],json!(call.invocation_id()));
}

#[test]
fn a_complete_product_without_admission_is_not_consolidation_success() {
    let call=call();
    let result=RuntimeResult::default();
    let mut bytes=serde_json::to_vec(&json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,
        "request_id":call.correlation,"result":result})).unwrap();
    bytes.push(b'\n');
    assert!(call.validate(&bytes).is_err());
}
