use mrc_discovery_protocol as error_test_wire;
#[path="../../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Regressions at the executable protocol boundary, using the Cargo-built binary.
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn discovery() -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .args(["describe", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}
fn request(cwd: &std::path::Path) -> Value {
    json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"exec","request_id":"contract-test","config":{}, "input":{
        "command":"printf contract", "cwd":cwd, "timeout_seconds":2,"max_output_bytes":100
    }})
}
fn run(request: &Value) -> (bool, Value, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{request}\n").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    (
        output.status.success(),
        serde_json::from_slice(if output.stdout.is_empty(){b"{}"}else{&output.stdout}).unwrap(),
        if output.stderr.is_empty(){Value::Null}else{error_test::terminal(&output.stderr).unwrap()},
    )
}
fn reject(request: &Value, error: &str) {
    let (success, _output,record) = run(request);
    assert!(!success,"rejection must be nonzero");
    assert!(matches!(record["outcome"].as_str(),Some("rejected"|"failed")));
    assert_eq!(record["code"], error);
}
#[test]
fn discovery_never_waits_for_stdin_or_uses_runtime_environment() {
    let cwd = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .args(["describe", "--json"])
        .current_dir(cwd.path())
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", "/nonexistent")
        .env("OPENAI_API_KEY", "discovery-secret-sentinel")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep the pipe open, with runtime-like poisoned input available. Discovery
    // must not require EOF, parse this request or start its command.
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(b"not valid JSON; touch should-not-exist\n");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            panic!("discovery waited for runtime input");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    drop(stdin);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert!(output.stdout.ends_with(b"\n"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("discovery-secret-sentinel"));
    assert_eq!(std::fs::read_dir(cwd.path()).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        discovery()
    );
}
#[test]
fn metadata_and_tool_advertisement_share_definitions() {
    let d = discovery();
    assert_eq!(d["discovery_version"], 2);
    assert_eq!(d["component"]["id"], "exec");
    assert_eq!(d["component"]["executable"], "mrc-tool-exec");
    assert_eq!(d["component"]["version"], env!("CARGO_PKG_VERSION"));
    let c = &d["contracts"][0];
    assert_eq!(c["version"], 1);
    assert_eq!(c["max_input_bytes"], 1_048_576);
    assert_eq!(c["invocation"], json!(["invoke"]));
    assert_eq!(c["configuration_location"], "request.config");
    let props = &c["request"]["properties"];
    assert_eq!(
        c["configuration"]["properties"]["capture_directory"],
        props["config"]["properties"]["capture_directory"]
    );
    assert_eq!(c["configuration"], mrc_wire_shell::tool_exec::configuration_schema("exec"));
    assert!(!c["configuration"]["required"].as_array().is_some_and(|fields| fields.contains(&json!("capture_directory"))));
    let args = &props["input"];
    let (_, output,_record) = run(&json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"describe_tools","input":{},"config":{}}));
    let tool = &output["result"]["tools"][0];
    assert_eq!(&tool["parameters"], args);
    assert_eq!(args, &mrc_wire_shell::tool_exec::arguments_schema());
    assert_eq!(args["properties"]["command"]["minLength"], 1);
    assert!(args["properties"]["command"]["pattern"].is_string());
    assert_eq!(args["required"], json!(["command", "cwd", "max_output_bytes"]));
    assert_eq!(args["properties"]["timeout_seconds"]["minimum"], 0);
    assert_eq!(args["properties"]["timeout_seconds"]["maximum"], 3600);
    assert_eq!(args["properties"]["max_output_bytes"]["maximum"], 1_048_576);
}
#[test]
fn required_unknown_type_and_semantic_constraints_are_enforced_before_effects() {
    let cwd = tempfile::tempdir().unwrap();
    let mut base = request(cwd.path());
    base["input"]["command"] = json!("touch executed");
    let d = discovery();
    for name in d["contracts"][0]["request"]["required"].as_array().unwrap() {
        let mut r = base.clone();
        r.as_object_mut().unwrap().remove(name.as_str().unwrap());
        reject(
            &r,
            if name == "input" {
                "invalid_arguments"
            } else {
                "invalid_request"
            },
        );
    }
    for name in d["contracts"][0]["request"]["properties"]["input"]["required"]
        .as_array()
        .unwrap()
    {
        let mut r = base.clone();
        r["input"]
            .as_object_mut()
            .unwrap()
            .remove(name.as_str().unwrap());
        reject(&r, "invalid_arguments");
    }
    for (name, value) in [
        ("command", json!("")),
        ("command", json!("touch executed\u{0}")),
        ("command", json!(42)),
        ("cwd", json!("relative")),
        ("cwd", json!(cwd.path().join("absent"))),
        ("timeout_seconds", json!(3601)),
        ("max_output_bytes", json!(0)),
        ("max_output_bytes", json!(1048577)),
        ("timeout_seconds", json!(1.5)),
        ("timeout_seconds", json!(1.0)),
        ("timeout_seconds", json!("2")),
        ("unknown", json!(true)),
    ] {
        let mut r = base.clone();
        r["input"][name] = value;
        reject(&r, "invalid_arguments");
    }
    for (name, value) in [
        ("version", json!(2)),
        ("operation", json!("other")),
        ("request_id", json!("")),
        ("unknown", json!(true)),
    ] {
        let mut r = base.clone();
        r[name] = value;
        reject(&r, "invalid_request");
    }
    let mut r = base.clone();
    r["config"]["capture_directory"] = json!(cwd.path().join("absent"));
    reject(&r, "output_capture_setup_failed");
    r["config"]["capture_directory"] = json!(true);
    reject(&r, "invalid_request");
    assert_eq!(std::fs::read_dir(cwd.path()).unwrap().count(), 0);
}
#[test]
fn explicit_optional_and_limit_semantics_match_discovery() {
    let cwd = tempfile::tempdir().unwrap();
    let d = discovery();
    let props = &d["contracts"][0]["request"]["properties"]["input"]["properties"];
    for bound in ["minimum", "maximum"] {
        let mut r = request(cwd.path());
        r["input"]["timeout_seconds"] = props["timeout_seconds"][bound].clone();
        r["input"]["max_output_bytes"] = props["max_output_bytes"][bound].clone();
        for explicit_null in [false, true] {
            if explicit_null {
                r["config"]["capture_directory"] = Value::Null;
            }
            let (success, output,_record) = run(&r);
            assert!(success);
            assert!(output.get("status").is_none());
            assert_eq!(output["result"]["stdout"]["retained"], Value::Null);
        }
    }
    assert_eq!(std::fs::read_dir(cwd.path()).unwrap().count(), 0);
    let capture = tempfile::tempdir().unwrap();
    let mut r = request(cwd.path());
    r["config"]["capture_directory"] = json!(capture.path());
    assert!(run(&r).0);
    assert_eq!(
        std::fs::read(capture.path().join("stdout.bin")).unwrap(),
        b"contract"
    );
    assert_eq!(
        std::fs::read(capture.path().join("stderr.bin")).unwrap(),
        b""
    );
    r["input"]["command"] = json!("touch executed");
    reject(&r, "output_capture_setup_failed");
    assert!(!cwd.path().join("executed").exists());
    assert_eq!(
        std::fs::read(capture.path().join("stdout.bin")).unwrap(),
        b"contract"
    );
}

#[test]
fn discovery_syntax_and_input_framing_are_explicit() {
    for args in [vec!["describe"], vec!["describe", "--json", "--events"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
    let cwd = tempfile::tempdir().unwrap();
    let mut r = request(cwd.path());
    let limit = discovery()["contracts"][0]["max_input_bytes"]
        .as_u64()
        .unwrap() as usize;
    r["input"]["command"] = json!(" ".repeat(limit));
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped())
        .spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(format!("{r}\n").as_bytes());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(std::fs::read_dir(cwd.path()).unwrap().count(), 0);
}

#[test]
fn ambiguous_envelopes_are_rejected_without_effects() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(format!("{}\n", r#"{"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":2,"version":1,"operation":"exec","input":{"command":"true","cwd":"/tmp","timeout_seconds":1,"max_output_bytes":1},"config":{}}"#).as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(),Some(2));
    assert_eq!(
        error_test::terminal(&output.stderr).unwrap()["code"],
        "invalid_request"
    );
}

#[test]
fn discovery_advertises_operation_results_and_serialized_bound() {
    let d = discovery();
    for contract in d["contracts"].as_array().unwrap() {
        assert_eq!(contract["max_output_bytes"], 16_777_216);
        let response = &contract["response"];
        assert_eq!(response["properties"]["protocol"], mrc_discovery_protocol::schemas::product()["properties"]["protocol"]);
        assert!(response["properties"].get("settlement").is_none());
        assert_eq!(response["additionalProperties"], false);
        let results = response["properties"]["result"]["oneOf"].as_array().unwrap();
        let failure = results.last().unwrap();
        assert_eq!(failure["properties"]["result_complete"]["const"], false);
        assert_eq!(failure["properties"]["operation_status"]["const"], "failed");
        assert_eq!(failure["required"], json!(["result_complete","operation_status","error"]));
        let overflow = &results[results.len() - 2];
        assert_eq!(overflow["properties"]["omitted_payloads"]["const"], json!(["operation_result"]));
        if contract["id"] == "exec.exec" {
            assert_eq!(results.len(), 4);
            assert_eq!(results[1]["required"], json!(["capture_setup"]));
            let mut expected = mrc_discovery_protocol::schemas::generated::<mrc_wire_shell::tool_exec::ResultData>();
            expected["properties"]["result_complete"] = json!({"type":"boolean"});
            expected["properties"]["error"] = json!({"type":"object","required":["code","message"],"additionalProperties":false,
                "properties":{"code":{"type":"string","pattern":"^[a-z][a-z0-9_]*$"},"message":{"type":"string"}}});
            expected["properties"]["operation_status"] = json!({"enum":["completed","failed","cancelled","limit"]});
            expected["properties"]["settlement"] = json!({"const":"uncertain"});
            assert_eq!(results[0], expected);
        } else {
            assert_eq!(results.len(), 3);
            let (_, output,_record) = run(&json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"describe_tools","input":{},"config":{}}));
            let fields = &results[0]["properties"]["tools"]["items"]["properties"];
            let tool = &output["result"]["tools"][0];
            assert_eq!(fields["parameters"]["const"], tool["parameters"]);
            assert_eq!(tool["working_directory_config"], "default_cwd");
            for (name, value) in tool.as_object().unwrap() {
                assert_eq!(&fields[name]["const"], value, "{name}");
            }
        }
    }
}
