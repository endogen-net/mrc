use mrc_wire_entry::handoff::Origin;
use mrc_discovery_protocol::validation::Validate;
use serde_json::{json, Value};

// The nonempty Setup config emitted by mrc-cli's Options::setup_config.
fn cli_origin() -> Value {
    json!({
        "version": 1,
        "goal": {"id":"current-goal", "name":"/current", "runtime":"native",
                 "scope_id":"existing-scope", "account":null, "session_id":"existing-session"},
        "activity_id":null, "host_socket":"/source/host.sock",
        "broker_socket":"/source/broker.sock", "error_socket":null,
        "runtime_directory":"/source/profiles",
        "interfaces": {
            "goal":{"endpoint":{"command":"/source/bin/mrc-goal","args":["invoke"]},
                    "config":{"database_path":"/source/goals.sqlite"}},
            "setup":{"endpoint":{"command":"/source/bin/mrc-setup","args":["invoke"]},
                     "config":{
                         "runtime_directory":"/source/profiles",
                         "tool_directory":"/source/tools", "environment":"ordinary",
                         "resources":{"state":{"database_path":"/source/history.sqlite"},
                                      "auth":{"directory":"/source/auth"}},
                         "builtin":{"host":"/source/host.sock", "broker":"/source/broker.sock",
                                    "goal_database":"/source/goals.sqlite",
                                    "runtime_directory":"/source/profiles"}
                     }}
        }
    })
}

#[test]
fn cli_setup_bindings_validate_and_survive_handoff_unchanged() {
    let value = cli_origin();
    let origin: Origin = serde_json::from_value(value.clone()).unwrap();
    origin.validate().unwrap();
    assert_eq!(serde_json::to_value(origin).unwrap(), value);
}

#[test]
fn handoff_uses_setup_configuration_contract() {
    for invalid in [
        json!({"directory":"/obsolete"}),
        json!({"runtime_directory":"relative"}),
        json!({"tool_directory":"relative"}),
        json!({"resources":[]}),
        json!({"builtin":{"host":"relative", "broker":"/source/broker.sock",
                         "goal_database":"/source/goals.sqlite", "runtime_directory":"/source/profiles"}}),
    ] {
        let mut value = cli_origin();
        value["interfaces"]["setup"]["config"] = invalid;
        let origin: Origin = serde_json::from_value(value).unwrap();
        assert!(origin.validate().is_err());
    }
    let mut value = cli_origin();
    value["interfaces"]["setup"]["config"] = json!({});
    serde_json::from_value::<Origin>(value).unwrap().validate().unwrap();
}
