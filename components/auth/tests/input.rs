use mrc_auth::{AuthError, definitions, input};
use serde_json::{Value, json};
fn request() -> Value {
    json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc", "version":1, "operation":"credentials",
        "input":{"account_id":"exact-account"}, "config":{"directory":"/tmp/auth-input-test"}})
}
#[test]
fn normalized_values_and_discovery_share_rules() {
    let value = request();
    let normalized = input::normalize(value, false).unwrap();
    assert_eq!(normalized.operation, input::Operation::Credentials { account_id: "exact-account".into() });
    assert_eq!(normalized.directory.as_path().to_str(), Some("/tmp/auth-input-test"));
    assert!(normalized.output_targets.is_empty());
    assert!(normalized.request_id.is_none());
    let discovery = definitions::discovery();
    let contract = discovery.contracts.iter().find(|c| c.id == "credentials").unwrap();
    assert_eq!(contract.request, input::schema("credentials").unwrap());
    assert_eq!(input::schema("credentials").unwrap()["properties"]["input"]["required"], json!(["account_id"]));
}
#[test]
fn rejects_missing_unknown_and_malformed_values() {
    for field in ["protocol", "version", "operation", "input", "config"] {
        let mut value = request(); value.as_object_mut().unwrap().remove(field);
        assert!(matches!(input::normalize(value, false).err().unwrap().category(), AuthError::InvalidRequest));
    }
    for account in [json!(null), json!(""), json!("bad\naccount"), json!("a".repeat(257)), json!(42)] {
        let mut value = request(); value["input"]["account_id"] = account;
        assert!(matches!(input::normalize(value, false).err().unwrap().category(), AuthError::InvalidRequest));
    }
    for (field, replacement) in [("protocol", json!("legacy")), ("version", json!(2)), ("input", json!({})), ("config", json!({"directory":"relative"})), ("observation", json!({"socket_path":"relative"})), ("unknown", json!(true))] {
        let mut value = request(); value[field] = replacement;
        assert!(matches!(input::normalize(value, false).err().unwrap().category(), AuthError::InvalidRequest));
    }
    assert!(matches!(input::normalize(request(), true), Err(AuthError::UnsafeOutput)));
}
#[test]
fn normalization_has_no_filesystem_or_observer_effects() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("absent");
    let socket = temp.path().join("observer");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut value = request();
    value["config"]["directory"] = json!(store);
    value["output_targets"] = json!([{"id":"auth","socket_path":socket,"select":{"kinds":["diagnostic"],"components":[]}}]);
    let normalized = input::normalize(value.clone(), false).unwrap();
    assert!(!normalized.output_targets.is_empty());
    value["input"] = json!({});
    assert!(input::normalize(value, false).is_err());
    assert!(!store.exists());
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}
#[test]
fn current_entry_rejects_storage_before_observer() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("observer");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_mrc-auth"))
        .args(["status", "--directory", "relative", "--observation-socket-path"])
        .arg(&socket).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}
#[test]
fn declared_environment_precedence_and_no_fallback() {
    let temp = tempfile::tempdir().unwrap();
    for (xdg, succeeds, expected) in [
        (Some(temp.path().join("xdg")), true, temp.path().join("xdg/mrc/auth")),
        (None, true, temp.path().join("home/.config/mrc/auth")),
        (Some(std::path::PathBuf::from("relative")), false, temp.path().join("unused")),
    ] {
        if succeeds {
            let cfg=expected.parent().unwrap();
            std::fs::create_dir_all(cfg).unwrap();
            std::fs::write(cfg.join("config.yaml"),serde_json::json!({"paths":{"config":cfg,"state":cfg,"data":cfg}}).to_string()).unwrap();
        }
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_mrc-auth"));
        command.arg("status").env("HOME", temp.path().join("home")).env_remove("XDG_CONFIG_HOME");
        if let Some(xdg) = xdg { command.env("XDG_CONFIG_HOME", xdg); }
        assert_eq!(command.output().unwrap().status.success(), succeeds);
        if succeeds { assert!(expected.is_dir()); }
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_mrc-auth"))
        .arg("status").env_remove("XDG_CONFIG_HOME").env_remove("HOME").output().unwrap();
    assert!(!output.status.success());
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_mrc-auth"))
        .args(["status", "--directory"]).arg(temp.path().join("explicit"))
        .env("XDG_CONFIG_HOME", "relative").env_remove("HOME").output().unwrap();
    assert!(output.status.success());
}
#[test]
fn current_entry_rejects_account_before_effects() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("absent");
    let socket = temp.path().join("observer");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_mrc-auth"))
        .arg("check").arg("").arg("--directory").arg(&store).arg("--observation-socket-path").arg(&socket)
        .output().unwrap();
    assert!(!output.status.success());
    assert!(!store.exists());
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}
