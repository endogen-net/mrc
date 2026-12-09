use mrc_discovery_protocol::{codec, validation::Validate};
use mrc_wire_provider::auth;
use serde_json::json;

#[test]
fn credentials_request_round_trips_the_existing_interface() {
    let request = auth::Request::credentials("550e8400-e29b-41d4-a716-446655440000".parse().unwrap(), "exact-account".into(),"/test/auth".into());
    let bytes = codec::encode(&request, auth::MAX_REQUEST_BYTES).unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), json!({
        "trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"credentials",
        "input":{"account_id":"exact-account"},"config":{"directory":"/test/auth"}
    }));
    let decoded: auth::Request = codec::decode(&bytes, auth::MAX_REQUEST_BYTES).unwrap();
    assert_eq!(decoded.operation().unwrap(), auth::Operation::Credentials { account_id: "exact-account".into() });
}
#[test]
fn operations_reject_mismatched_input_and_unknown_fields() {
    for operation in ["check", "credentials", "logout"] {
        let valid = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":operation,
            "input":{"account_id":"account"},"config":{"directory":"/test/auth"}});
        let bytes = serde_json::to_vec(&valid).unwrap();
        assert!(codec::decode::<auth::Request>(&bytes, auth::MAX_REQUEST_BYTES).is_ok());
        for input in [json!({}), json!({"account_id":null}), json!({"account_id":""}),
            json!({"account_id":"bad\naccount"}), json!({"account_id":"a".repeat(257)}),
            json!({"account_id":"account","extra":true})] {
            let mut invalid = valid.clone(); invalid["input"] = input;
            assert!(codec::decode::<auth::Request>(&serde_json::to_vec(&invalid).unwrap(), auth::MAX_REQUEST_BYTES).is_err());
        }
    }
    let mut status = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"status","input":{},"config":{"directory":"/test/auth"}});
    assert!(codec::decode::<auth::Request>(&serde_json::to_vec(&status).unwrap(), auth::MAX_REQUEST_BYTES).is_ok());
    status["input"] = json!({"account_id":"account"});
    assert!(codec::decode::<auth::Request>(&serde_json::to_vec(&status).unwrap(), auth::MAX_REQUEST_BYTES).is_err());
}
#[test]
fn config_is_structural_and_does_not_resolve_environment_or_filesystem() {
    let mut request = auth::Request::credentials("550e8400-e29b-41d4-a716-446655440000".parse().unwrap(), "account".into(),"/test/auth".into());
    for path in ["relative", "/tmp/../auth", "/tmp/\0auth", ""] {
        request.0.config.directory = path.into();
        assert!(request.validate().is_err());
    }
    request.0.config.directory = "/nonexistent/auth-contract-shape".into();
    assert!(request.validate().is_ok());
    let mut value = serde_json::to_value(&request).unwrap();
    value["config"]["directory"] = json!(null);
    assert!(codec::decode::<auth::Request>(&serde_json::to_vec(&value).unwrap(), auth::MAX_REQUEST_BYTES).is_err());
}
#[test]
fn ambiguous_requests_and_credentials_are_rejected() {
    let duplicate = br#"{"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"credentials","input":{"account_id":"a","account_id":"b"},"config":{"directory":"/test/auth"}}"#;
    assert!(codec::decode::<auth::Request>(duplicate, auth::MAX_REQUEST_BYTES).is_err());
    let mut product = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{
        "account_id":"account","access_token":"synthetic-token","expires_at":0}});
    // Time validity is content/operational policy, not the structural contract.
    assert!(codec::decode::<auth::CredentialProduct>(&serde_json::to_vec(&product).unwrap(), auth::MAX_RESPONSE_BYTES).is_ok());
    for token in ["", "bad\ntoken"] {
        product["result"]["access_token"] = json!(token);
        assert!(codec::decode::<auth::CredentialProduct>(&serde_json::to_vec(&product).unwrap(), auth::MAX_RESPONSE_BYTES).is_err());
    }
}

#[test]
fn remaining_machine_products_use_the_shared_shapes() {
    let results = [
        json!({"accounts":[{"account_id":"account","client_id":"client","method":"dynamic","subject":"subject",
            "email":null,"state":"refresh_required","expires_at":null}]}),
        json!({"account_id":"account","usable":true,"expires_at":0}),
        json!({"account_id":"account","local_tokens_cleared":true,"remote_revocation_confirmed":true}),
    ];
    for result in results {
        let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"request_id":"correlation","result":result});
        let product: auth::MachineProduct = codec::decode(&serde_json::to_vec(&value).unwrap(), auth::MAX_RESPONSE_BYTES).unwrap();
        let bytes = codec::encode(&product, auth::MAX_RESPONSE_BYTES).unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), value);
    }
}

#[test]
fn status_requires_nullable_fields_and_a_known_state() {
    let account = json!({"account_id":"account","client_id":"client","method":"dynamic","subject":"subject",
        "email":null,"state":"authentication_required","expires_at":null});
    for field in ["account_id", "client_id", "subject", "email", "state", "expires_at"] {
        let mut invalid = account.clone(); invalid.as_object_mut().unwrap().remove(field);
        let product = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{"accounts":[invalid]}});
        assert!(codec::decode::<auth::MachineProduct>(&serde_json::to_vec(&product).unwrap(), auth::MAX_RESPONSE_BYTES).is_err(), "{field}");
    }
    for state in ["unknown", "authenticated "] {
        let mut invalid = account.clone(); invalid["state"] = json!(state);
        let product = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{"accounts":[invalid]}});
        assert!(codec::decode::<auth::MachineProduct>(&serde_json::to_vec(&product).unwrap(), auth::MAX_RESPONSE_BYTES).is_err());
    }
    for state in ["authenticated", "refresh_required", "refresh_uncertain", "plan_permission_disabled", "authentication_required"] {
        let mut valid = account.clone(); valid["state"] = json!(state);
        let product = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{"accounts":[valid]}});
        assert!(codec::decode::<auth::MachineProduct>(&serde_json::to_vec(&product).unwrap(), auth::MAX_RESPONSE_BYTES).is_ok());
    }
}

#[test]
fn failed_completion_and_extra_fields_are_not_success_products() {
    for result in [
        json!({"account_id":"account","usable":false,"expires_at":0}),
        json!({"account_id":"account","local_tokens_cleared":false,"remote_revocation_confirmed":true}),
        json!({"account_id":"account","local_tokens_cleared":true,"remote_revocation_confirmed":false}),
        json!({"accounts":[],"extra":true}),
        json!({"account_id":"account","usable":true,"expires_at":0,"extra":true}),
        json!({"account_id":"account","local_tokens_cleared":true,"remote_revocation_confirmed":true,"extra":true}),
    ] {
        let product = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":result});
        assert!(codec::decode::<auth::MachineProduct>(&serde_json::to_vec(&product).unwrap(), auth::MAX_RESPONSE_BYTES).is_err());
    }
}
