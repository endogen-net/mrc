use mrc_discovery_protocol::{codec, validation::Validate};
use mrc_wire_broker::broker::*;
use serde_json::json;

fn request(command: serde_json::Value) -> serde_json::Value {
    json!({"protocol":"mrc-broker","version":VERSION,
        "request_id":"12345678-1234-4234-8234-123456789abc","command":command})
}
fn valid(value: &serde_json::Value) -> bool {
    codec::decode::<Request>(&serde_json::to_vec(value).unwrap(), MAX_CONTROL).is_ok()
}

#[test]
fn enabling_requires_explicit_flag_and_has_bounded_default_storage() {
    let command = json!({"operation":"configure_collection","target_id":"receiver","enabled":true});
    let decoded: Request = codec::decode(
        &serde_json::to_vec(&request(command.clone())).unwrap(),
        MAX_CONTROL,
    )
    .unwrap();
    assert!(
        matches!(decoded.command,Command::ConfigureCollection{enabled:true,max_bytes,..} if max_bytes==default_collection_bytes())
    );
    let mut missing = command.clone();
    missing.as_object_mut().unwrap().remove("enabled");
    assert!(!valid(&request(missing)));
    for limit in [0, MAX_COLLECTION_BYTES + 1] {
        let mut bad = command.clone();
        bad["max_bytes"] = json!(limit);
        assert!(!valid(&request(bad)));
    }
}

#[test]
fn reads_validate_cursor_identity_and_io_bounds() {
    let command = json!({"operation":"read_collection","target_id":"receiver",
        "collection_id":"12345678-1234-4234-8234-123456789abc","offset":0,"max_bytes":65536,"wait_ms":30000});
    assert!(valid(&request(command.clone())));
    for (key, value) in [
        ("max_bytes", json!(0)),
        ("max_bytes", json!(65537)),
        ("wait_ms", json!(30001)),
        ("collection_id", json!("bad-id")),
    ] {
        let mut bad = command.clone();
        bad[key] = value;
        assert!(!valid(&request(bad)));
    }
    let mut old = request(command);
    old["version"] = json!(VERSION - 1);
    assert!(!valid(&old));
}

#[test]
fn collection_responses_validate_bytes_offsets_and_loss_facts() {
    use base64::Engine;
    let info = CollectionInfo {
        collection_id: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
        max_bytes: 128,
        retained_bytes: 4,
        observed_records: 1,
        dropped_records: 0,
        stopped: None,
    };
    let make = |info: CollectionInfo, next_offset| Response {
        request_id: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
        report_id: None,
        protocol: Protocol::MrcBroker,
        version: VERSION,
        reply: Reply::CollectionRead {
            target_id: "receiver".into(),
            collection: info,
            offset: 1,
            next_offset,
            data_base64: base64::engine::general_purpose::STANDARD.encode(b"abc"),
        },
    };
    assert!(make(info.clone(), 4).validate().is_ok());
    assert!(make(info.clone(), 3).validate().is_err());
    let mut invalid = info.clone();
    invalid.retained_bytes = 3;
    assert!(make(invalid, 4).validate().is_err());
    let mut invalid = info;
    invalid.dropped_records = 1;
    assert!(make(invalid, 4).validate().is_err());
}
