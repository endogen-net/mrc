use mrc_discovery_protocol as protocol;
use protocol::{
    interfaces::{broker, tool_broker},
    validation::Validate,
};
use serde_json::{Value, json};

fn request(op: &str, input: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
        "operation":op,"input":input,"config":{"broker_socket_path":"/broker.sock"}})
}
#[test]
fn narrow_operations_and_trusted_bindings() {
    for (op, input) in [
        ("endpoint_list", json!({})),
        ("endpoint_inspect", json!({"target_id":"receiver"})),
    ] {
        assert!(tool_broker::Request::parse(request(op, input), true).is_ok());
    }
    for (op, input) in [
        ("endpoint_open", json!({})),
        ("endpoint_inspect", json!({})),
        ("endpoint_list", json!({"broker_socket_path":"/other.sock"})),
        ("endpoint_inspect", json!({"target_id":"bad/id"})),
    ] {
        assert!(tool_broker::Request::parse(request(op, input), true).is_err());
    }
    for timeout in [0, 301] {
        let mut r = request("endpoint_list", json!({}));
        r["config"]["timeout_seconds"] = json!(timeout);
        assert!(tool_broker::Request::parse(r, true).is_err());
    }
}
fn endpoint() -> Value {
    json!({"target_id":"receiver","socket_path":"/receiver.sock","deleting":false,
        "ingress_ready":true,"attach_available":true,"advertisement":{
            "host_socket":"/host.sock","select":{"kinds":["data"]},"scope":{"type":"session","session_id":"g"}},"exports":[]})
}
#[test]
fn endpoint_facts_are_bounded_and_structurally_validated() {
    let decode = |v| {
        serde_json::from_value::<broker::EndpointInfo>(v)
            .unwrap()
            .validate()
    };
    assert!(decode(endpoint()).is_ok());
    let mut e = endpoint();
    e["deleting"] = json!(true);
    assert!(decode(e).is_err());
    let mut e = endpoint();
    e["advertisement"]["scope"] = json!({"type":"session","session_id":""});
    assert!(decode(e).is_err());
    let mut e = endpoint();
    e["exports"] = json!([{"export_id":"e","remote_socket":"/remote.sock","forward_process_alive":false},
        {"export_id":"e","remote_socket":"/remote.sock","forward_process_alive":true}]);
    assert!(decode(e).is_err());
    let r: tool_broker::EndpointResult =
        serde_json::from_value(json!({"type":"targets","target_ids":["same","same"]})).unwrap();
    assert!(r.validate().is_err());
    let r: tool_broker::EndpointResult = serde_json::from_value(
        json!({"type":"targets","target_ids":(0..129).map(|i|format!("t{i}")).collect::<Vec<_>>()}),
    )
    .unwrap();
    assert!(r.validate().is_ok());
}
#[test]
fn service_inspection_uses_existing_protocol_without_adding_effects() {
    let req = json!({"protocol":"mrc-broker","request_id":"12345678-1234-4234-8234-123456789abc","version":broker::VERSION,"command":{"operation":"inspect","target_id":"receiver"}});
    assert!(
        protocol::codec::decode::<broker::Request>(
            &serde_json::to_vec(&req).unwrap(),
            broker::MAX_CONTROL
        )
        .is_ok()
    );
    let response = json!({"protocol":"mrc-broker","request_id":"12345678-1234-4234-8234-123456789abc","version":broker::VERSION,"reply":{"type":"endpoint","endpoint":endpoint()}});
    assert!(
        protocol::codec::decode::<broker::Response>(
            &serde_json::to_vec(&response).unwrap(),
            broker::MAX_RESPONSE
        )
        .is_ok()
    );
    assert!(
        tool_broker::request_schema(false)["oneOf"]
            .as_array()
            .unwrap()
            .len()
            == 5
    );
}

#[test]
fn live_read_requires_explicit_bounds_within_trusted_ceilings() {
    let input = json!({"target_id":"receiver", "limits":{"duration_seconds":1,"max_records":2,"max_bytes":4096}});
    assert!(tool_broker::Request::parse(request("endpoint_read", input.clone()), true).is_ok());
    assert!(
        tool_broker::Request::parse(
            request("endpoint_read", json!({"target_id":"receiver"})),
            true
        )
        .is_err()
    );
    for (field, bad) in [
        ("duration_seconds", 0),
        ("duration_seconds", 31),
        ("max_records", 0),
        ("max_records", 129),
        ("max_bytes", 0),
        ("max_bytes", 1_048_577),
    ] {
        let mut i = input.clone();
        i["limits"][field] = json!(bad);
        assert!(tool_broker::Request::parse(request("endpoint_read", i), true).is_err());
    }
    let mut req = request("endpoint_read", input.clone());
    req["config"]["read_limits"] = json!({"duration_seconds":1,"max_records":1,"max_bytes":4096});
    assert!(tool_broker::Request::parse(req, true).is_err());
    let mut i = input;
    i["socket_path"] = json!("/untrusted.sock");
    assert!(tool_broker::Request::parse(request("endpoint_read", i), true).is_err());
}
#[test]
fn live_results_require_matching_target_and_limit_reason() {
    let input: tool_broker::ReadInput = serde_json::from_value(json!({"target_id":"receiver",
        "limits":{"duration_seconds":1,"max_records":1,"max_bytes":4096}}))
    .unwrap();
    let mut v = json!({"target_id":"receiver","records":[],"bytes_read":0,"end_reason":"deadline"});
    let valid = |v| {
        serde_json::from_value::<tool_broker::LiveRead>(v)
            .unwrap()
            .validate_for(&input)
    };
    assert!(valid(v.clone()).is_ok());
    v["end_reason"] = json!("record_limit");
    assert!(valid(v.clone()).is_err());
    v["end_reason"] = json!("byte_limit");
    assert!(valid(v.clone()).is_err());
    v["bytes_read"] = json!(4096);
    assert!(valid(v.clone()).is_ok());
    v["target_id"] = json!("other");
    assert!(valid(v).is_err());
}

#[test]
fn broker_errors_require_explicit_uncertainty_and_current_version() {
    for uncertain in [false,true] {
        let mut value=serde_json::json!({"protocol":"mrc-broker","request_id":"12345678-1234-4234-8234-123456789abc","version":broker::VERSION,
            "report_id":"12345678-1234-4234-8234-123456789abc","reply":{"type":"error","code":"export_unavailable","effects_uncertain":uncertain}});
        let bytes=serde_json::to_vec(&value).unwrap();
        let response:broker::Response=mrc_discovery_protocol::codec::decode(&bytes,broker::MAX_RESPONSE).unwrap();
        assert!(matches!(response.reply,broker::Reply::Error{effects_uncertain,..} if effects_uncertain==uncertain));
        value["reply"].as_object_mut().unwrap().remove("effects_uncertain");
        assert!(mrc_discovery_protocol::codec::decode::<broker::Response>(&serde_json::to_vec(&value).unwrap(),broker::MAX_RESPONSE).is_err());
        value["reply"]["effects_uncertain"]=serde_json::json!(uncertain);
        value["version"]=serde_json::json!(4);
        assert!(mrc_discovery_protocol::codec::decode::<broker::Response>(&serde_json::to_vec(&value).unwrap(),broker::MAX_RESPONSE).is_err());
    }
}

#[test]
fn collection_reads_require_identity_cursor_and_explicit_bounds() {
    let input = json!({"target_id":"receiver", "collection_id":"12345678-1234-4234-8234-123456789abc",
        "offset":0, "max_bytes":65536, "wait_ms":30000});
    assert!(tool_broker::Request::parse(request("endpoint_read_collection", input.clone()), true).is_ok());
    for (key, value) in [("target_id", json!("bad/id")), ("collection_id", json!("bad")),
        ("offset", json!(-1)), ("max_bytes", json!(0)), ("max_bytes", json!(65537)),
        ("wait_ms", json!(30001)), ("socket_path", json!("/untrusted.sock"))] {
        let mut bad = input.clone();
        bad[key] = value;
        assert!(tool_broker::Request::parse(request("endpoint_read_collection", bad), true).is_err(), "{key}");
    }
    for key in ["collection_id", "offset", "max_bytes", "wait_ms"] {
        let mut bad = input.clone();
        bad.as_object_mut().unwrap().remove(key);
        assert!(tool_broker::Request::parse(request("endpoint_read_collection", bad), true).is_err());
    }
    let names = tool_broker::Operation::schema_definitions(false);
    assert!(names.iter().any(|(n, ..)| *n == "endpoint_read_collection"));
    assert!(tool_broker::response_schema()["x-mrc-operation-results"]["endpoint_read_collection"].is_object());
}

#[test]
fn collection_tool_results_validate_binary_ranges_and_loss_facts() {
    let result = json!({"type":"collection_read", "target_id":"receiver", "offset":1, "next_offset":4,
        "data_base64":"AP9h", "collection":{"collection_id":"12345678-1234-4234-8234-123456789abc",
            "max_bytes":100, "retained_bytes":4, "observed_records":2, "dropped_records":1, "stopped":"limit"}});
    let valid = |v| serde_json::from_value::<tool_broker::EndpointResult>(v).unwrap().validate();
    assert!(valid(result.clone()).is_ok());
    for (key, value) in [("next_offset", json!(3)), ("offset", json!(5)),
        ("data_base64", json!("invalid!")), ("target_id", json!("bad/id"))] {
        let mut bad = result.clone();
        bad[key] = value;
        assert!(valid(bad).is_err());
    }
    let mut bad = result;
    bad["collection"]["stopped"] = json!(null);
    assert!(valid(bad).is_err());
}
