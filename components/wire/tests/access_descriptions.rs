use mrc_discovery_protocol::{commands::{Access, Outcome, Target}, validation::Validate, *};
use serde_json::json;

fn contract() -> Contract {
    Contract {
        owner: Some("widget".into()), id: "widget-api".into(), version: 1,
        invocation: vec!["invoke".into()], transport: "stdin-json-line".into(),
        max_input_bytes: 4096, max_output_bytes: Some(4096),
        request: json!({"oneOf":[{"type":"object","properties":{
            "protocol":{"const":"mrc-component"},"operation":{"const":"resize"},"input":{"type":"object",
                "description":"Resize a widget.","properties":{"size":{"type":"integer"}}}}}]}),
        response: Some(json!({"type":"object"})), configuration: json!({}),
        configuration_location: "config".into(), execution: None,
    }
}
fn discovery() -> Discovery {
    Discovery {
        discovery_version: DISCOVERY_VERSION,
        component: Component { id: "adapter-identity".into(), executable: "unrelated-executable".into(),
            version: "1".into(), description: "An adapter, not the semantic owner.".into(), role: None },
        contracts: vec![contract()], live_interfaces: vec![],
    }
}
fn live() -> interfaces::mailbox::LiveDescription {
    interfaces::mailbox::LiveDescription{response:None,max_response_bytes:None, component: "widget".into(), interface: "widget-control".into(), version: 1,
        schema: json!({"oneOf":[{"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","description":"Resize this instance.",
            "properties":{"type":{"const":"resize"},"size":{"type":"integer"}},"required":["type","size"]}]}) }
}

#[test]
fn projections_preserve_owner_access_target_and_outcome_without_copying_contracts() {
    let mut d = discovery(); d.live_interfaces.push(live()); d.validate().unwrap();
    let bin = d.contracts[0].capabilities().unwrap();
    let live = d.live_interfaces[0].capabilities().unwrap();
    assert_eq!(bin[0].owner, "widget"); assert_eq!(live[0].owner, "widget");
    assert_eq!(bin[0].command.operation, live[0].command.operation);
    assert_eq!(bin[0].access, Access::Bin); assert_eq!(live[0].access, Access::Live);
    assert_eq!(bin[0].target, Target::ConfiguredEndpoint); assert_eq!(live[0].target, Target::ExactInstance);
    assert_eq!(bin[0].max_input_bytes, 4096);
    assert_eq!(live[0].max_input_bytes, interfaces::mailbox::MAX_BYTES as u64);
    assert_eq!((bin[0].interface, bin[0].version), ("widget-api", 1));
    assert_eq!((live[0].interface, live[0].version), ("widget-control", 1));
    assert!(matches!(bin[0].outcome, Outcome::Process { response: Some(_), .. }));
    assert!(matches!(live[0].outcome, Outcome::ReceiptOnly));
    assert_eq!(bin[0].command.request_schema(), d.contracts[0].request);
    assert_eq!(live[0].command.request_schema(), d.live_interfaces[0].schema);
    let encoded = serde_json::to_value(&d).unwrap();
    assert!(!encoded["live_interfaces"][0].as_object().unwrap().contains_key("instance_id"));
    assert!(!encoded["live_interfaces"][0].as_object().unwrap().contains_key("socket_path"));
}

#[test]
fn exposed_operations_require_an_explicit_valid_owner_not_adapter_name_inference() {
    for owner in [None, Some(""), Some("bad owner"), Some("/widget"), Some("a.b")] {
        let mut d = discovery(); d.contracts[0].owner = owner.map(str::to_owned);
        assert!(d.validate().is_err(), "{owner:?}");
    }
    let mut informational = discovery();
    informational.contracts[0].owner = None;
    informational.contracts[0].request = json!({"type":"object"});
    informational.validate().unwrap();
    assert!(informational.contracts[0].capabilities().unwrap().is_empty());
}

#[test]
fn discovery_rejects_conflicting_interfaces_operations_and_legacy_live_embedding() {
    let mut d = discovery(); d.contracts.push(contract()); assert!(d.validate().is_err());
    let mut d = discovery(); let mut duplicate = contract(); duplicate.id = "another-api".into();
    d.contracts.push(duplicate); assert!(d.validate().is_err());
    let mut d = discovery(); d.live_interfaces = vec![live(), live()]; assert!(d.validate().is_err());
    let mut d = discovery(); let mut duplicate = live(); duplicate.interface = "another-control".into();
    d.live_interfaces = vec![live(), duplicate]; assert!(d.validate().is_err());
    let mut d = discovery(); d.contracts[0].request["x-mrc-mailbox"] = live().schema;
    assert!(d.validate().is_err());
}

#[test]
fn discovery_v2_has_strict_compatibility_and_present_metadata_cannot_be_null() {
    let d = discovery();
    let value = serde_json::to_value(&d).unwrap();
    let validator = jsonschema::validator_for(&schemas::discovery()).unwrap();
    assert!(validator.is_valid(&value));
    for field in ["owner"] {
        let mut value = value.clone(); value["contracts"][0][field] = json!(null);
        assert!(serde_json::from_value::<Discovery>(value.clone()).is_err());
        assert!(!validator.is_valid(&value));
    }
    let mut value = value.clone(); value["live_interfaces"] = json!(null);
    assert!(serde_json::from_value::<Discovery>(value).is_err());
    let mut old = discovery(); old.discovery_version = 1; assert!(old.validate().is_err());
    assert_eq!(schemas::discovery(), serde_json::from_str::<serde_json::Value>(include_str!("../schemas/discovery.json")).unwrap());
}
