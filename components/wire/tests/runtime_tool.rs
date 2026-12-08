use mrc_discovery_protocol::{interfaces::tool_runtime::*, validation::Validate};
use serde_json::{Value, json};
const ID: &str = "12345678-1234-4234-8234-123456789abc";
fn config() -> Value {
    let endpoint = json!({"command":"/bin/component","args":["invoke"]});
    json!({"host_socket_path":"/host.sock","broker_socket_path":"/broker.sock","submit_endpoint":endpoint,
        "submission":{"setup_endpoint":endpoint,"auth_endpoint":endpoint,"consolidate_endpoint":endpoint},
        "runtime_directory":"/profiles",
        "actor_id":"model"})
}
fn request(op: &str, input: Value, config: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":ID,"operation":op,"input":input,"config":config})
}
#[test]
fn submission_requires_prompt_and_runtime_with_optional_session() {
    for input in [
        json!({"prompt":"x","runtime":"test"}),
        json!({"prompt":"x","runtime":"test","session_id":"session"}),
    ] {
        assert!(Request::parse(request("runtime_submit", input, config()), true).is_ok());
    }
    for input in [
        json!({"prompt":"x"}),
        json!({"prompt":"x","runtime":"test","goal_id":"goal"}),
        json!({"prompt":" ","runtime":"test"}),
        json!({"prompt":"x","runtime":"../bad"}),
        json!({"prompt":"x","runtime":"test","actor":{"kind":"user"}}),
    ] {
        assert!(Request::parse(request("runtime_submit", input, config()), true).is_err());
    }
}
#[test]
fn model_cannot_supply_identity_transport_or_executable() {
    for key in [
        "actor_id",
        "host_socket_path",
        "submit_endpoint",
        "runtime_gate",
    ] {
        let mut input = json!({"prompt":"x","runtime":"test"});
        input[key] = json!("override");
        assert!(Request::parse(request("runtime_submit", input, config()), true).is_err());
    }
    for key in ["actor_id", "host_socket_path", "submit_endpoint"] {
        let mut cfg = config();
        cfg.as_object_mut().unwrap().remove(key);
        assert!(
            Request::parse(
                request(
                    "runtime_submit",
                    json!({"prompt":"x","runtime":"test"}),
                    cfg
                ),
                true
            )
            .is_err()
        );
    }
}
#[test]
fn gate_binding_is_required_only_on_tool_side() {
    let input = json!({"prompt":"x","runtime":"test"});
    assert!(Request::parse(request("runtime_submit", input.clone(), config()), false).is_err());
    let cfg = json!({"runtime":config(),"runtime_gate":{"adapter_binary":"/bin/mrc-runtime-invoke","socket_path":"/gate.sock"}});
    assert!(Request::parse(request("runtime_submit", input.clone(), cfg.clone()), false).is_ok());
    assert!(Request::parse(request("runtime_submit", input, cfg), true).is_err());
}
#[test]
fn collection_reads_are_explicitly_bounded() {
    let mut input = json!({"handle":{"invocation_id":ID,"collection_id":ID}});
    assert!(Request::parse(request("runtime_read", input.clone(), config()), true).is_ok());
    for (key, value) in [
        ("max_bytes", json!(0)),
        ("max_bytes", json!(65537)),
        ("wait_ms", json!(30001)),
    ] {
        input[key] = value;
        assert!(Request::parse(request("runtime_read", input.clone(), config()), true).is_err());
        input.as_object_mut().unwrap().remove(key);
    }
}
#[test]
fn result_cursors_and_collection_identity_are_validated() {
    let handle = Handle {
        invocation_id: ID.parse().unwrap(),
        collection_id: ID.parse().unwrap(),
    };
    let collection = mrc_discovery_protocol::interfaces::broker::CollectionInfo {
        collection_id: handle.collection_id,
        max_bytes: 100,
        retained_bytes: 3,
        observed_records: 1,
        dropped_records: 0,
        stopped: None,
    };
    let mut r = RuntimeResult {
        invocation_id: Some(handle.invocation_id),
        handle: Some(handle),
        collection: Some(collection),
        offset: Some(0),
        next_offset: Some(3),
        data_base64: Some("YWJj".into()),
        ..Default::default()
    };
    assert!(r.validate().is_ok());
    r.next_offset = Some(4);
    assert!(r.validate().is_err());
    r.next_offset = Some(3);
    r.invocation_id = None;
    assert!(r.validate().is_err());
}
#[test]
fn tool_discovery_uses_shared_input_definitions() {
    let defs = Operation::schema_definitions(false);
    assert_eq!(defs.len(), 20);
    assert!(defs.iter().any(|(name, _, _, _)| *name == "runtime_consolidate_goal"));
    let queue_names: Vec<_> = defs
        .iter()
        .filter(|(n, _, _, _)| n.starts_with("queue_"))
        .map(|(n, _, _, _)| *n)
        .collect();
    assert_eq!(
        queue_names,
        vec![
            "queue_create",
            "queue_collections",
            "queue_rename",
            "queue_move",
            "queue_clear",
            "queue_add",
            "queue_list",
            "queue_read",
            "queue_edit",
            "queue_delete",
            "queue_restore",
            "queue_start",
            "queue_stop",
            "queue_autostart"
        ]
    );
    for (_, input, _, _) in defs {
        assert_eq!(input["additionalProperties"], json!(false));
    }
    assert_eq!(Operation::schema_definitions(true).len(), 19);
}
#[test]
fn goal_submission_is_explicit_and_uses_trusted_bindings(){
 let mut cfg=config();
 let input=json!({"goal":{"name":"/projects/test"},"prompt":"next"});
 assert!(Request::parse(request("runtime_submit_goal",input.clone(),cfg.clone()),true).is_err());
 cfg["goals"]=json!({"endpoint":{"command":"/bin/mrc-goal","args":["invoke"]},"config":{"database_path":"/goals.db"}});
 assert!(Request::parse(request("runtime_submit_goal",input.clone(),cfg.clone()),true).is_ok());
 for bad in [json!({"prompt":"next"}),json!({"goal":{"name":"test"},"prompt":" "}),json!({"goal":{"id":"goal"},"prompt":"next","session_id":"override"}),json!({"goal":{"id":"goal"},"prompt":"next","actor_id":"user"})]{
  assert!(Request::parse(request("runtime_submit_goal",bad,cfg.clone()),true).is_err());
 }
 cfg["goals"]["config"]["database_path"]=json!("relative");
 assert!(Request::parse(request("runtime_submit_goal",input,cfg),true).is_err());
}
