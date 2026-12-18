use protocol as error_test_wire;
#[path="../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Executable-only discovery and definition/validation agreement checks.
use protocol::Discovery;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mrc-run"))
}
fn describe() -> Discovery {
    let output = command()
        .args(["describe", "--json"])
        .env_clear()
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    assert!(output.stderr.is_empty());
    assert_eq!(output.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    assert_eq!(output.stdout.last(), Some(&b'\n'));
    serde_json::from_slice(&output.stdout).unwrap()
}
fn execute(input: &str, args: &[&str]) -> Output {
    let mut child = command()
        .arg("invoke")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{input}\n").as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}
fn fixture(dir: &Path) -> Value {
    let turn = dir.join("turn");
    fs::write(
        &turn,
        r#"#!/usr/bin/python3
import json, sys
from pathlib import Path
value = json.load(sys.stdin)
Path(sys.argv[1]).write_text(json.dumps(value))
print(json.dumps({'protocol':'mrc-component','version':1, 'trace_id':value['trace_id'], 'request_id':value['request_id'], 'result':{'result_complete':True,'turn':{'text':'ok', 'calls':[],
 'continuation':{'provider':'opaque','reasoning':{'unknown':['kept']}}}}}))
"#,
    )
    .unwrap();
    fs::set_permissions(&turn, fs::Permissions::from_mode(0o700)).unwrap();
    json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run",
        "input":{"items":[],"history":[{"type":"message","message":{"role":"user","content":"private-input"}},
                   {"type":"continuation","continuation":{"unknown":{"reasoning":[1,2]}}},
                   {"type":"tool_result","id":"previous-id","output":{"bytes":"preserved"}}]},
        "config":{"credentials":{"type":"snapshot","access_token":"sensitive-test-token","expires_at":0},
        "settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
        "turn_endpoint":{"command":turn,"args":[dir.join("request.json")]},
        "execute_endpoint":{"command":dir.join("missing-execute")}}})
}
fn assert_rejected(value: &Value, error: &str, dir: &Path) -> Value {
    let output = execute(&value.to_string(), &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let outcome: Value = error_test::terminal(&output.stderr).unwrap();
    assert_eq!(outcome["code"], error);
    assert_eq!(outcome.get("settlement"), None);
    assert!(
        !dir.join("request.json").exists(),
        "rejection must precede child effects"
    );
    outcome
}

#[test]
fn static_discovery_never_reads_stdin_or_uses_runtime_resources() {
    let dir = TempDir::new().unwrap();
    let socket = dir.path().join("observer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = command()
        .args(["describe", "--json"])
        .env_clear()
        .env("PATH", dir.path().join("no-executables"))
        .env("ACCESS_TOKEN", "must-not-appear")
        .env("OBSERVATION_SOCKET_PATH", &socket)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep stdin open and silent: any attempted EOF read would block.
    let stdin = child.stdin.take().unwrap();
    // Discovery can exceed a pipe buffer. Drain output while keeping stdin
    // open, so output backpressure is not mistaken for waiting on input.
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let stdout_reader = thread::spawn(move || { let mut bytes=Vec::new(); stdout.read_to_end(&mut bytes).unwrap(); bytes });
    let stderr_reader = thread::spawn(move || { let mut bytes=Vec::new(); stderr.read_to_end(&mut bytes).unwrap(); bytes });
    let end = Instant::now() + Duration::from_secs(2);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= end {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("discovery waited for runtime input");
        }
        thread::sleep(Duration::from_millis(5));
    }
    drop(stdin);
    let mut output = child.wait_with_output().unwrap();
    output.stdout = stdout_reader.join().unwrap();
    output.stderr = stderr_reader.join().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let ad: Discovery = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(ad.discovery_version, 2);
    assert_eq!(ad.component.id, "run");
    protocol::validation::Validate::validate(&ad).unwrap();
    assert_eq!(ad.contracts[0].owner.as_deref(), Some("run"));
    assert!(ad.contracts[0].request.get("x-mrc-mailbox").is_none());
    assert_eq!(ad.live_interfaces.len(), 1);
    let live = &ad.live_interfaces[0];
    assert_eq!(live.component, "run");
    assert_eq!(live.schema, mrc_wire_session::run::live_description().schema);
    let operations:std::collections::BTreeSet<_>=live.commands().unwrap().iter().map(|c| c.operation).collect();
    assert_eq!(operations,std::collections::BTreeSet::from(["pause","resume","scratch","steering","set_reasoning_effort"]));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains("must-not-appear"));
    assert!(!text.contains(&dir.path().display().to_string()));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        1,
        "only caller's socket exists"
    );
}
#[test]
fn advertisement_covers_the_owned_contract_and_sensitive_fields() {
    let ad = describe();
    assert_eq!(ad.contracts.len(), 1);
    let contract = &ad.contracts[0];
    assert_eq!(contract.id, "run");

    assert_eq!(contract.transport, "stdin-json-line");
    assert_eq!(contract.configuration_location, "request.config");
    assert_eq!(contract.max_input_bytes, 16_777_216);
    assert_eq!(
        contract.max_output_bytes,
        Some((mrc_run::contract::OUTPUT_LIMIT+mrc_run::text::STREAM_LIMIT) as u64)
    );
    assert_eq!(
        contract.response.as_ref().unwrap(),
        &mrc_wire_session::run::stream_schema()
    );
    assert_eq!(contract.invocation, vec!["invoke"]);
    assert_eq!(
        contract.request["required"],
        json!(["trace_id", "protocol", "version", "operation", "input", "config"])
    );
    let properties = contract.request["properties"]["config"]["properties"]
        .as_object()
        .unwrap();
    assert_eq!(properties["output_mode"]["default"], "single");
    assert_eq!(properties["output_mode"]["enum"],json!(["single","stream"]));
    assert_eq!(properties["max_turns"]["default"], Value::Null);
    assert_eq!(properties["max_turns"]["anyOf"][0]["maximum"], json!(usize::MAX));
    assert_eq!(properties["max_tool_calls"]["default"], Value::Null);
    assert_eq!(properties["max_tool_calls"]["anyOf"][0]["minimum"], 0);
    assert_eq!(properties["compact_threshold"]["default"], 100_000);
    assert_eq!(properties["compact_threshold"]["minimum"], 1_000);
    assert_eq!(properties["request_timeout_seconds"]["default"], 0);
    assert_eq!(properties["tool_timeout_seconds"]["default"], 0);
    assert_eq!(properties["dynamic_reasoning"]["default"], true);
    assert_eq!(properties["dynamic_reasoning"]["type"], "boolean");
    assert!(!properties.contains_key("credential_source"));
    assert_eq!(properties["credentials"]["oneOf"][0]["properties"]["source"]["properties"]["account_id"]["x-mrc-max-utf8-bytes"], mrc_wire_provider::auth::MAX_ACCOUNT_ID_BYTES);
    assert_eq!(properties["artifact"]["default"], Value::Null);
    assert_eq!(properties["tool_binaries"]["default"], json!([]));
    assert!(
        contract.request["properties"]["observation"]
            .get("default")
            .is_none()
    );
    assert_eq!(
        properties["credentials"]["oneOf"][1]["properties"]["access_token"]["x-mrc-sensitive"],
        true
    );
    assert_eq!(
        properties["settings"]["properties"]["instructions"]["x-mrc-sensitive"],
        true
    );
    assert_eq!(
        properties["turn_endpoint"]["properties"]["args"]["x-mrc-sensitive"],
        true
    );
    for (name, value) in contract.configuration["properties"].as_object().unwrap() {
        assert_eq!(
            value, &properties[name],
            "configuration must project the identical field"
        );
    }
    assert!(
        contract.configuration["properties"]
            .get("history")
            .is_none()
    );
    fn check(schema: &Value) {
        // Referenced component schemas own their metadata conventions. The
        // containing Run field was checked above; do not impose Run's field
        // annotations on generated Mailbox/Invocation contracts.
        if schema.get("$schema").is_some() { return; }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for field in properties.values() {
                assert!(field["x-mrc-sensitive"].is_boolean());
                assert!(field["description"].as_str().is_some_and(|d| !d.is_empty()));
                if field["x-mrc-sensitive"] == true {
                    assert!(field.get("default").is_none());
                }
            }
        }
        match schema {
            Value::Object(o) => o.values().for_each(check),
            Value::Array(a) => a.iter().for_each(check),
            _ => {}
        }
    }
    check(&contract.request);
    assert!(
        contract.request["x-mrc-invocation-options"]["properties"]
            .get("events")
            .is_none()
    );
}
#[test]
fn advertised_omission_defaults_and_prepared_data_reach_selected_binary() {
    let dir = TempDir::new().unwrap();
    let mut input = fixture(dir.path());
    input["config"]["include_evidence"]=json!(true);
    let ad = describe();
    let output = execute(&input.to_string(), &[]);
    assert!(output.status.success(), "{:?}", output);
    let outcome: Value = serde_json::from_slice(&output.stdout).unwrap();
    let sent: Value =
        serde_json::from_slice(&fs::read(dir.path().join("request.json")).unwrap()).unwrap();
    assert_eq!(
        sent["config"]["request_timeout_seconds"],
        ad.contracts[0].request["properties"]["config"]["properties"]["request_timeout_seconds"]["default"]
    );
    let mut settings=input["config"]["settings"].clone();settings["parallel_tool_calls"]=json!(true);assert_eq!(sent["config"]["settings"],settings);
    assert_eq!(sent["input"]["context"], input["input"]["history"]);
    assert_eq!(
        sent["config"]["credentials"],
        json!({"access_token":input["config"]["credentials"]["access_token"],"expires_at":input["config"]["credentials"]["expires_at"]})
    );
    assert_eq!(outcome["result"]["result_complete"], true);
    let prepared=input["input"]["history"].as_array().unwrap();
    let returned=outcome["result"]["evidence"]["history"].as_array().unwrap();
    assert_eq!(&returned[..prepared.len()],prepared.as_slice());
    assert!(returned.len()>prepared.len());
    assert_eq!(outcome["result"]["evidence"]["artifacts"], json!([]));
    assert_eq!(
        outcome["result"]["evidence"]["history"][3]["continuation"]["reasoning"]["unknown"],
        json!(["kept"])
    );
    assert!(
        !String::from_utf8(output.stdout)
            .unwrap()
            .contains("sensitive-test-token")
    );
    // Endpoint-owned validation is not copied: an empty model/token remains
    // structurally accepted and the selected fixture owns its acceptance.
    let mut input = input;
    input["config"]["settings"]["model"] = json!("");
    input["config"]["credentials"]["access_token"] = json!("");
    input["config"]["artifact"] = Value::Null;
    input["config"]["max_turns"] =
        ad.contracts[0].request["properties"]["config"]["properties"]["max_turns"]["anyOf"][0]["minimum"]
            .clone();
    input["config"]["max_tool_calls"] = json!(0);
    assert_eq!(
        execute(&input.to_string(), &["--events"]).status.code(),
        Some(2)
    );
}
#[test]
fn definition_bounds_shapes_and_required_fields_reject_before_child_effects() {
    let dir = TempDir::new().unwrap();
    let original = fixture(dir.path());
    let ad = describe();
    for name in [
        "request_timeout_seconds",
        "tool_timeout_seconds",
    ] {
        let mut value = original.clone();
        value["config"][name] = json!(
            ad.contracts[0].request["properties"]["config"]["properties"][name]["maximum"]
                .as_u64()
                .unwrap()
                + 1
        );
        let outcome = assert_rejected(&value, "input_invalid", dir.path());
        assert!(
            outcome.get("result").is_none(),
            "invalid requests are rejected before conversation admission"
        );
    }
    for (bad, code) in [(json!({"socket_path":"relative"}), "input_invalid"), (json!({"socket_path":"/tmp/socket","extra":true}), "input_invalid"), (json!({}), "input_invalid")] {
        let mut value = original.clone();
        value["config"]["execute_observation"] = bad;
        assert_rejected(&value, code, dir.path());
    }
    for (bad, code) in [(json!(null), "input_invalid"),(json!({"socket_path":"relative"}), "input_invalid"),(json!({"socket_path":"/tmp/socket","extra":true}), "input_invalid")] {
        let mut value=original.clone();value["config"]["execute_error_socket"]=bad;assert_rejected(&value,code,dir.path());
    }
    for name in ad.contracts[0].request["required"].as_array().unwrap() {
        let mut value = original.clone();
        value
            .as_object_mut()
            .unwrap()
            .remove(name.as_str().unwrap());
        assert_rejected(&value, "input_invalid", dir.path());
    }
    for (name, bad) in [
        ("version", json!(2)),
        ("unexpected", json!(true)),
        ("max_turns", json!(0)),
        ("max_turns", json!(-1)),
        ("compact_threshold", json!(999)),
        ("request_timeout_seconds", json!(1.0)),
        ("observation", Value::Null),
        ("tool_binaries", json!([""])),
        ("settings", json!({"model":"fixture","effort":"guessed"})),
    ] {
        let mut value = original.clone();
        if matches!(name, "version" | "unexpected" | "observation") {
            value[name] = bad;
        } else {
            value["config"][name] = bad;
        }
        assert_rejected(&value, "input_invalid", dir.path());
    }
    let mut value = original.clone();
    select_output(&mut value,"observation",&("relative.sock"),&["diagnostic"]);
    assert_rejected(&value, "input_invalid", dir.path());
    select_output(&mut value,"observation",&(dir.path().join("unavailable.sock")),&["diagnostic"]);
    assert_eq!(
        execute(
            &value.to_string(),
            &["--observation-socket-path", "/tmp/another.sock"]
        )
        .status
        .code(),
        Some(2)
    );
    let raw = original
        .to_string()
        .replacen("\"version\":1", "\"version\":1,\"version\":1", 1);
    let output = execute(&raw, &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(!dir.path().join("request.json").exists());
}
#[test]
fn discovery_syntax_is_exact_and_help_version_are_non_operational() {
    for args in [
        vec!["describe"],
        vec!["describe", "--json", "--events"],
        vec!["--events", "describe", "--json"],
        vec![
            "describe",
            "--json",
            "--observation-socket-path",
            "/tmp/unused.sock",
        ],
        vec!["describe", "--json", "--json"],
        vec!["describe", "--help"],
    ] {
        let output = command().args(args).stdin(Stdio::null()).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(error_test::terminal(&output.stderr).unwrap()["code"], "invalid_cli");
    }
    for arg in ["--help", "--version"] {
        let output = command()
            .arg(arg)
            .env_clear()
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(!output.stdout.is_empty());
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn tool_call_budgets_accept_zero_and_values_past_former_ceiling() {
    for limit in [0, 8192, 16_384, 100_000, 100_001] {
        let dir = TempDir::new().unwrap();
        let mut input = fixture(dir.path());
        input["config"]["max_tool_calls"] = json!(limit);
        let output = execute(&input.to_string(), &[]);
        assert!(output.status.success(), "limit {limit}: {:?}", output);
        assert!(dir.path().join("request.json").exists());
    }
}

#[test]
fn invalid_owned_values_never_connect_observer_or_invoke_provider() {
    let dir = TempDir::new().unwrap();
    let socket = dir.path().join("observer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    for (name, invalid) in [
        ("version", json!(2)),
        ("max_turns", json!(0)),
        ("max_turns", json!(-1)),
        ("max_tool_calls", json!("unlimited")),
        ("request_timeout_seconds", json!(3601)),
        ("tool_timeout_seconds", json!(3601)),
        ("turn_endpoint", json!({"command":""})),
        ("execute_endpoint", json!({"command":""})),
        ("tool_binaries", json!([""])),
    ] {
        let mut input = fixture(dir.path());
        select_output(&mut input,"observation",&(socket),&["diagnostic"]);
        if name == "version" {
            input[name] = invalid;
        } else {
            input["config"][name] = invalid;
        }
        assert_rejected(&input, "input_invalid", dir.path());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
    for name in [
        "credentials",
        "history",
        "settings",
        "turn_endpoint",
        "execute_endpoint",
    ] {
        let mut input = fixture(dir.path());
        select_output(&mut input,"observation",&(socket),&["diagnostic"]);
        if name == "history" {
            input["input"].as_object_mut().unwrap().remove(name);
        } else {
            input["config"].as_object_mut().unwrap().remove(name);
        }
        assert_rejected(&input, "input_invalid", dir.path());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn input_establishes_owned_conversation_and_declared_defaults() {
    use mrc_run::core_contract::Entry;
    let dir = TempDir::new().unwrap();
    let input = fixture(dir.path());
    let request = mrc_run::contract::decode(input.to_string().as_bytes()).unwrap();
    let ad = describe();
    let fields = &ad.contracts[0].request["properties"]["config"]["properties"];
    assert_eq!(request.max_turns, None);
    assert_eq!(request.max_tool_calls, None);
    assert_eq!(fields["compact_threshold"]["default"], request.compact_threshold);
    assert!(fields["max_turns"]["default"].is_null());
    assert!(fields["max_tool_calls"]["default"].is_null());
    assert_eq!(
        request.request_timeout_seconds,
        fields["request_timeout_seconds"]["default"]
            .as_u64()
            .unwrap()
    );
    assert_eq!(
        request.tool_timeout_seconds,
        fields["tool_timeout_seconds"]["default"].as_u64().unwrap()
    );
    assert!(request.settings.instructions.is_empty());
    assert!(matches!(request.settings.reasoning_effort,mrc_wire_provider::turn::Effort::None));
    assert!(request.execute_endpoint.args.is_empty());
    assert!(request.tool_binaries.is_empty());
    assert!(request.artifact.is_none());
    assert!(request.output_targets.is_empty());
    assert_eq!(request.history.len(), 3);
    match &request.history[0] {
        Entry::Message(message) => assert_eq!(message.content, "private-input"),
        _ => panic!("Input must normalize message entries"),
    }
    match &request.history[1] {
        Entry::Turn(replay) => assert_eq!(replay, &input["input"]["history"][1]["continuation"]),
        _ => panic!("Input must normalize continuation entries"),
    }
    match &request.history[2] {
        Entry::ToolResult { id, output } => {
            assert_eq!(id, "previous-id");
            assert_eq!(output, &input["input"]["history"][2]["output"]);
        }
        _ => panic!("Input must normalize tool results"),
    }
}

#[test]
fn max_turns_accepts_large_values_and_enforces_bounds() {
    let dir = TempDir::new().unwrap();
    for value in [1, 101, 256, 100_000, 100_001] {
        let mut input = fixture(dir.path());
        input["config"]["max_turns"] = json!(value);
        let request = mrc_run::contract::decode(input.to_string().as_bytes()).unwrap();
        assert_eq!(request.max_turns, Some(value));
    }
    for value in [json!(0), json!(-1), json!("1"), json!(1.5)] {
        let mut input = fixture(dir.path());
        input["config"]["max_turns"] = json!(value);
        assert!(mrc_run::contract::decode(input.to_string().as_bytes()).is_err());
    }
    for field in ["max_turns", "max_tool_calls"] {
        let mut input = fixture(dir.path());
        input["config"][field] = Value::Null;
        let request = mrc_run::contract::decode(input.to_string().as_bytes()).unwrap();
        if field == "max_turns" { assert_eq!(request.max_turns, None); }
        else { assert_eq!(request.max_tool_calls, None); }
    }
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}

#[test]
fn dynamic_reasoning_defaults_true_and_accepts_only_booleans() {
    let dir = TempDir::new().unwrap();
    let mut input = fixture(dir.path());
    assert!(mrc_run::contract::decode(input.to_string().as_bytes()).unwrap().dynamic_reasoning);
    for enabled in [false, true] {
        input["config"]["dynamic_reasoning"] = json!(enabled);
        assert_eq!(mrc_run::contract::decode(input.to_string().as_bytes()).unwrap().dynamic_reasoning, enabled);
    }
    for invalid in [json!("false"), json!(0), Value::Null] {
        input["config"]["dynamic_reasoning"] = invalid;
        assert_rejected(&input, "input_invalid", dir.path());
    }
}
