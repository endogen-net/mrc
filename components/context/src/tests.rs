use crate::{contract, core, domain::ReplayFormat, session::Cancellation};
use serde_json::{Value, json};
fn trace() -> mrc_discovery_protocol::correlation::TraceId { "11111111-1111-4111-8111-111111111111".parse().unwrap() }

fn valid() -> Value {
    let source = json!({"endpoint":{"command":"explicit-program", "args":["invoke", "a b", "$HOME", ""]},
        "config":{"database_path":"/not/opened/source.sqlite"}});
    json!({"trace_id":trace(), "protocol":"mrc-component", "version":1, "operation":"build",
        "input":{"scope_id":" scope/unchanged ", "prompt":"\nλ\u{0000}",
            "policies":[{"document_id":"p", "revision":2}, {"document_id":"p", "revision":2}]},
        "config":{"state":source, "understanding":source, "policy":source,
            "replay_format":"openai_responses_v1", "budget_bytes":1048576}})
}

#[test]
fn normalization_preserves_values_and_uses_schema_defaults() {
    let a = contract::normalize(&valid()).unwrap_or_else(|_| panic!("valid request"));
    assert_eq!(a.build.scope.0, " scope/unchanged ");
    assert_eq!(a.build.prompt, "\nλ\u{0000}");
    assert_eq!(a.build.policies.len(), 2);
    assert_eq!(a.build.policies[0], a.build.policies[1]);
    assert_eq!(a.build.state.args, ["invoke", "a b", "$HOME", ""]);
    assert_eq!(a.build.replay, ReplayFormat::ConversationV1);
    assert_eq!(a.build.limits.history_page_size, 100);
    assert_eq!(a.build.limits.max_source_bytes, 32 * 1024 * 1024);
    assert_eq!(a.build.limits.max_history_interactions, 10000);
    assert_eq!(a.build.limits.source_timeout_seconds, 0);
    assert_eq!(a.build.limits.build_timeout_seconds, 0);
    assert!(a.output_targets.is_empty());
}

#[test]
fn discovery_schema_is_the_validation_authority() {
    let d = contract::discovery();
    assert_eq!(d.contracts[0].request, contract::request_schema());
    assert_eq!(d.contracts[0].configuration, contract::request_schema()["properties"]["config"]);
    assert!(contract::conforms(&valid(), &d.contracts[0].request));
    for (pointer, value) in [
        ("/protocol", json!("mrc-context")), ("/version", json!(2)),
        ("/operation", json!("record")), ("/request_id", json!(null)),
        ("/input/scope_id", json!("")), ("/input/scope_id", json!("λ".repeat(129))),
        ("/input/scope_id", json!("a\u{0000}")), ("/input/prompt", json!(null)),
        ("/input/policies/0/revision", json!(0)), ("/input/policies/0/revision", json!(1.0)),
        ("/config/budget_bytes", json!(0)), ("/config/budget_bytes", json!(16777217)),
        ("/config/history_page_size", json!(1001)), ("/config/source_timeout_seconds", json!(null)),
        ("/config/state/endpoint/command", json!("")),
        ("/config/state/endpoint/args", json!(null)),
        ("/config/state/endpoint/args/1", json!("nul\u{0000}")),
        ("/config/state/config/database_path", json!("relative.db")),
        ("/config/replay_format", json!("unknown")),
    ] {
        let mut request = valid();
        if let Some(field) = request.pointer_mut(pointer) { *field = value; }
        else {
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            request.pointer_mut(parent).unwrap()[key] = value;
        }
        assert!(!contract::conforms(&request, &d.contracts[0].request), "{pointer}");
        assert!(contract::normalize(&request).is_err(), "{pointer}");
    }
    for pointer in ["", "/input", "/config", "/config/state", "/config/state/endpoint", "/input/policies/0"] {
        let mut request = valid();
        request.pointer_mut(pointer).unwrap()["unknown"] = json!("secret");
        assert!(contract::normalize(&request).is_err(), "{pointer}");
    }
}

#[test]
fn explicit_omission_and_integer_token_rules() {
    for pointer in ["/input", "/config", "/config/state/endpoint", "/input/policies/0"] {
        let request = valid();
        for key in request.pointer(pointer).unwrap().as_object().unwrap().keys() {
            let mut changed = request.clone();
            changed.pointer_mut(pointer).unwrap().as_object_mut().unwrap().remove(key);
            if (pointer == "/config" && key == "understanding") || (pointer == "/input" && key == "prompt") {
                assert!(contract::normalize(&changed).is_ok());
            } else {
                assert!(contract::normalize(&changed).is_err(), "{pointer}/{key}");
            }
        }
    }
    let mut value = valid();
    value["input"]["policies"][0]["revision"] = json!(i64::MAX);
    assert!(contract::normalize(&value).is_ok());
    value["input"]["policies"][0]["revision"] = json!(u64::MAX);
    assert!(contract::normalize(&value).is_err());
    value["input"]["policies"] = json!([]);
    value["input"]["prompt"] = json!("");
    value["config"]["state"]["endpoint"]["args"] = json!([]);
    assert!(contract::normalize(&value).is_ok());
    for token in ["1.0", "1e0", "-1", "18446744073709551616"] {
        let raw = serde_json::to_string(&valid()).unwrap().replace("\"revision\":2", &format!("\"revision\":{token}"));
        let value = mrc_discovery_protocol::codec::decode_value(raw.as_bytes(), raw.len()).unwrap();
        assert!(contract::normalize(&value).is_err(), "{token}");
    }
}

#[test]
fn history_only_configuration_is_explicit_and_policies_require_a_source() {
    let mut request = valid();
    request["input"]["policies"] = json!([]);
    request["config"].as_object_mut().unwrap().remove("understanding");
    request["config"].as_object_mut().unwrap().remove("policy");
    let admitted = contract::normalize(&request).unwrap_or_else(|_| panic!("State-only request"));
    assert!(admitted.build.understanding.is_none());
    assert!(admitted.build.policy.is_none());
    request["input"]["policies"] = json!([{"document_id":"required","revision":1}]);
    assert!(contract::normalize(&request).is_err());
    request["input"]["policies"] = json!([]);
    request["config"]["understanding"] = Value::Null;
    assert!(contract::normalize(&request).is_err());
}

#[test]
fn decoding_rejects_duplicates_utf8_and_depth() {
    for raw in [b"{\"x\":1,\"x\":2}".as_slice(), b"{\"nested\":{\"x\":1,\"x\":2}}",
        b"{\"x\":1,\"\\u0078\":2}", b"{\"x\":\"\xff\"}", b"{} {}"] {
        assert!(mrc_discovery_protocol::codec::decode_value(raw, raw.len()).is_err());
    }
    let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
    assert!(mrc_discovery_protocol::codec::decode_value(deep.as_bytes(), deep.len()).is_err());
}

#[test]
fn observation_and_correlation_are_strict_and_secret_safe() {
    let mut request = valid();
    request["request_id"] = json!("λ".repeat(128));
    assert!(contract::request_id(&request).is_some());
    request["input"]["prompt"] = json!(null);
    assert!(contract::normalize(&request).is_err());
    assert!(contract::request_id(&request).is_some());
    request["request_id"] = json!("λ".repeat(129));
    assert!(contract::request_id(&request).is_none());
    for observation in [json!(null), json!({"socket_path":"relative"}), json!({"socket_path":"/a", "extra":1}),
        json!({"socket_path":format!("/{}", "a".repeat(107))}), json!({"socket_path":"/a\u{0000}"})] {
        let mut request = valid();
        request["observation"] = observation;
        let error = contract::normalize(&request).err().unwrap();
        assert_eq!(error.code, "input_invalid");
        assert!(mrc_discovery_protocol::codec::encode(&error.record(None, Some(trace()), 1),8192).is_ok());
    }
}

#[test]
fn missing_dependency_fails_and_preexisting_cancellation_starts_nothing() {
    for cancelled in [false, true] {
        let admission = contract::normalize(&valid()).unwrap_or_else(|_| panic!("valid request"));
        let outcome = core::build(admission.build, &Cancellation::new(cancelled), admission.trace_id,&[]);
        assert_eq!(outcome.status_name(), if cancelled { "cancelled" } else { "failed" });
        assert_eq!(outcome.code, if cancelled { "cancelled" } else { "source_start_failed" });
        let record = serde_json::to_value(outcome.record(Some("id"), Some(trace()), 1)).unwrap();
        assert!(serde_json::from_value::<mrc_discovery_protocol::report::Report>(record.clone()).is_ok());
        assert_eq!(record["request_id"], "id");
        assert!(outcome.result.is_none());
    }
}

#[test]
fn completed_and_failure_schemas_are_distinct() {
    let mut outcome = contract::Outcome::failed("history_incomplete", "History is incomplete");
    assert!(mrc_discovery_protocol::codec::encode(&outcome.record(None, Some(trace()), 1),8192).is_ok());
    outcome.result = Some(json!({"history":[]}));
    assert!(!contract::conforms(&outcome.response(None, trace()), &contract::response_schema()));
    let mut response = contract::Outcome::completed(json!({})).response(None, trace());
    assert!(response.get("error").is_none());
    response["error"] = json!({"code":"history_incomplete","message":"invalid"});
    assert!(!contract::conforms(&response, &contract::response_schema()));
}

#[test]
fn malformed_error_records_are_rejected_by_the_shared_encoder() {
    let outcome = contract::Outcome::failed("history_incomplete", "incomplete");
    assert!(mrc_discovery_protocol::codec::encode(&outcome.record(Some(""), Some(trace()), 1),8192).is_err());
    let mut cancelled = contract::Outcome::cancelled();
    cancelled.uncertain = true;
    assert!(mrc_discovery_protocol::codec::encode(&cancelled.record(None, Some(trace()), 1),8192).is_err());
}

#[test]
fn preparation_rejects_run_and_consolidation_inputs() {
 let mut request=valid();request["operation"]=json!("consolidate");assert!(contract::normalize(&request).is_err());
 request["operation"]=json!("build");request["input"]["run"]=json!({});assert!(contract::normalize(&request).is_err());
}

#[test]
fn path_input_preserves_metadata_and_uses_shared_location_validation() {
    let mut request = valid();
    request["input"]["paths"] = json!([
        {"path":"/example/project","working_directory":true,"description":"Development"},
        {"path":"ssh://web/var/www/mrc","working_directory":false}
    ]);
    let admitted = contract::normalize(&request).unwrap_or_else(|_| panic!("valid paths"));
    assert_eq!(admitted.build.paths.len(), 2);
    assert_eq!(admitted.build.paths[1].path, "ssh://web/var/www/mrc");
    request["input"]["paths"][1]["working_directory"] = json!(true);
    assert!(contract::normalize(&request).is_err());
    request["input"]["paths"][1]["working_directory"] = json!(false);
    request["input"]["paths"][1]["path"] = json!("relative/path");
    assert!(contract::normalize(&request).is_err());
}

#[test]
fn source_ssh_connection_survives_admission() {
    let mut request=valid();
    request["config"]["state"]["endpoint"]["client"]=json!({"command":"/client-only/mrc-state","args":["invoke"]});
    request["config"]["state"]["endpoint"]["command"]=json!("/remote-only/mrc-state");
    request["config"]["state"]["endpoint"]["ssh"]=json!({"ssh_binary":"/usr/bin/ssh","destination":"server1","config_file":"/home/me/.ssh/config"});
    let admitted=contract::normalize(&request).unwrap_or_else(|_|panic!("valid remote source"));
    assert_eq!(admitted.build.state.ssh.as_ref().unwrap().destination,"server1");
    assert_eq!(admitted.build.state.command,"/remote-only/mrc-state");
    request["config"]["state"]["endpoint"]["ssh"]["destination"]=json!("-bad");
    assert!(contract::normalize(&request).is_err());
}
