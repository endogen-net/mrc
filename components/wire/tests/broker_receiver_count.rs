use mrc_discovery_protocol::{
    codec,
    interfaces::{broker, tool_broker::EndpointResult},
    validation::Validate,
};

#[test]
fn receiver_lists_exceed_128_in_service_and_tool_replies() {
    let target_ids: Vec<String> = (0..160).map(|i| format!("receiver-{i:03}")).collect();
    let response = broker::Response {
        request_id: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
        report_id: None,
        protocol: broker::Protocol::MrcBroker,
        version: broker::VERSION,
        reply: broker::Reply::Targets {
            target_ids: target_ids.clone(),
        },
    };
    let bytes = codec::encode(&response, broker::MAX_RESPONSE).unwrap();
    let decoded: broker::Response = codec::decode(&bytes, broker::MAX_RESPONSE).unwrap();
    assert!(
        matches!(decoded.reply, broker::Reply::Targets { target_ids: ids } if ids == target_ids)
    );
    assert!(EndpointResult::Targets { target_ids }.validate().is_ok());
}

#[test]
fn receiver_identifiers_and_duplicate_tool_ids_are_still_validated() {
    let response = broker::Response {
        request_id: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
        report_id: None,
        protocol: broker::Protocol::MrcBroker,
        version: broker::VERSION,
        reply: broker::Reply::Targets {
            target_ids: vec!["../invalid".into()],
        },
    };
    assert!(response.validate().is_err());
    assert!(
        EndpointResult::Targets {
            target_ids: vec!["../invalid".into()]
        }
        .validate()
        .is_err()
    );
    assert!(
        EndpointResult::Targets {
            target_ids: vec!["receiver".into(), "receiver".into()]
        }
        .validate()
        .is_err()
    );
}
