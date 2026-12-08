use protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Built executable only; shared imports are protocol-only. No dependency queries.
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
fn command() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mrc-execute"));
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}
fn bounded(mut child: std::process::Child) -> Output {
    // Drain concurrently so small pipe capacity cannot turn discovery into a
    // harness deadlock. Keep stdin owned/open until the child actually exits.
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = thread::spawn(move || {
        let mut bytes = vec![];
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let err = thread::spawn(move || {
        let mut bytes = vec![];
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("non-operational invocation blocked");
        }
        thread::sleep(Duration::from_millis(5));
    };
    Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

fn describe() -> (protocol::Discovery, Value) {
    // Keep stdin open: static discovery must not wait for EOF.
    let out = bounded(command().args(["describe", "--json"]).spawn().unwrap());
    assert!(out.status.success(), "{:?}", out);
    assert!(out.stderr.is_empty());
    assert!(out.stdout.ends_with(b"\n"));
    assert_eq!(out.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    (
        serde_json::from_slice(&out.stdout).unwrap(),
        serde_json::from_slice(&out.stdout).unwrap(),
    )
}
fn invoke(request: &Value) -> Output {
    let mut child = command().arg("invoke").spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{request}\n").as_bytes())
        .unwrap();
    bounded(child)
}
fn properties<'a>(d: &'a protocol::Discovery, op: &str) -> &'a Value {
    &d.contracts
        .iter()
        .find(|c| c.id == format!("execute.{op}"))
        .unwrap()
        .request["properties"]["config"]["properties"]
}
#[test]
fn complete_advertisement_uses_shared_discovery_and_configuration_projection() {
    let (d, value) = describe();
    assert_eq!(d.discovery_version, 2);
    assert_eq!(d.component.id, "execute");
    assert_eq!(d.component.executable, "mrc-execute");
    for op in ["describe", "execute"] {
        let c = d
            .contracts
            .iter()
            .find(|c| c.id == format!("execute.{op}"))
            .unwrap();
        assert_eq!(c.version, 1);
        assert_eq!(c.invocation, vec!["invoke"]);
        assert_eq!(c.transport, "stdin-json-line-capture-frames");
        assert_eq!(c.max_input_bytes, 16_777_216);
        assert_eq!(c.max_output_bytes, Some(16_777_216));
        assert_eq!(c.response.as_ref().unwrap(), &mrc_execute::output::schema(op));
        assert_eq!(c.response.as_ref().unwrap()["properties"]["result"]["anyOf"][1]
            ["properties"]["payloads_complete"]["const"], false);
        assert_eq!(c.configuration_location, "request.config");
        assert_eq!(c.request["additionalProperties"], false);
        assert_eq!(c.request["properties"]["operation"]["const"], op);
        assert_eq!(c.request["properties"]["version"]["const"], 1);
        for (name, schema) in c.configuration["properties"].as_object().unwrap() {
            assert_eq!(
                schema, &c.request["properties"]["config"]["properties"][name],
                "same field definition: {name}"
            );
        }
        assert!(c.request["properties"]["observation"]["properties"]["socket_path"]["x-mrc-runtime-constraints"][0].get("alternative_invocation").is_none());

    }
    let p = properties(&d, "execute");
    assert_eq!(p["timeout_seconds"]["default"], 0);
    assert_eq!(p["timeout_seconds"]["minimum"], 0);
    assert_eq!(p["timeout_seconds"]["maximum"], 3600);
    assert_eq!(p["artifact"]["default"], Value::Null);
    assert_eq!(p["workspace"]["default"], Value::Null);
    assert!(p["paths"].get("default").is_none());
    assert_eq!(
        d.contracts.iter().find(|c| c.id == "execute.execute").unwrap().request["properties"]["input"]["properties"]["calls"]["items"]["properties"]["arguments"]["type"],
        "object"
    );
    assert_eq!(
        d.contracts.iter().find(|c| c.id == "execute.execute").unwrap().request["properties"]["input"]["properties"]["calls"]["items"]["properties"]["arguments"]["x-mrc-sensitive"],
        true
    );
    fn metadata(schema: &Value) {
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for property in properties.values() {
                assert!(property["x-mrc-sensitive"].is_boolean());
                if property["x-mrc-sensitive"] == true {
                    assert!(property.get("default").is_none() || property["default"] == json!({}));
                }
                metadata(property);
            }
        }
        if let Some(items) = schema.get("items") {
            metadata(items);
        }
        if let Some(schemas) = schema.get("anyOf").and_then(Value::as_array) {
            for schema in schemas {
                metadata(schema);
            }
        }
    }
    for c in &d.contracts {
        metadata(&c.request);
        metadata(&c.configuration);
    }
    assert_eq!(value["contracts"].as_array().unwrap().len(), 5);
}
#[test]
fn discovery_ignores_stdin_environment_and_has_no_runtime_effects() {
    let d = tempfile::tempdir().unwrap();
    let socket = d.path().join("observer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    // Even request bytes waiting on stdin cannot select a dependency or observer.
    let marker = d.path().join("dependency-ran");
    let tool = d.path().join("dependency");
    fs::write(&tool, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let mut c = command();
    c.args(["describe", "--json"])
        .current_dir(d.path())
        .env_clear()
        .env("PATH", "/missing-executables")
        .env("CREDENTIAL_SENTINEL", "secret-discovery-must-not-include");
    let mut child = c.spawn().unwrap();
    let write = child.stdin.as_mut().unwrap().write_all(format!("{}\n",json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"execute","output_targets":[{"id":"observation","socket_path":socket,"select":{"kinds":["diagnostic"],"components":[]}}],"input":{"calls":[]},"config":{"paths":[tool],"artifact":{"binary":tool,"store_root":d.path().join("store")}}})).as_bytes());
    if let Err(error) = write {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let out = bounded(child);
    assert!(out.status.success());
    let (ordinary, _) = describe();
    let parsed: protocol::Discovery = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        serde_json::to_value(parsed).unwrap(),
        serde_json::to_value(ordinary).unwrap()
    );
    assert!(
        !String::from_utf8(out.stdout)
            .unwrap()
            .contains("secret-discovery-must-not-include")
    );
    assert!(!marker.exists());
    assert!(!d.path().join("store").exists());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
#[test]
fn invalid_discovery_syntax_is_nonoperational() {
    for args in [
        vec!["describe"],
        vec!["describe", "--json", "extra"],
        vec!["describe", "--help"],
        vec!["--json"],
        vec![
            "describe",
            "--json",
            "--observation-socket-path",
            "/tmp/not-used",
        ],
        vec!["--help", "describe", "--json"],
    ] {
        let out = bounded(command().args(args).spawn().unwrap());
        assert_eq!(out.status.code(), Some(2));
        assert!(serde_json::from_slice::<protocol::Discovery>(&out.stdout).is_err());
    }
}
#[test]
fn advertised_requirements_defaults_and_rejections_match_executable() {
    let (d, _) = describe();
    for op in ["describe", "execute"] {
        let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":op,"input":{},"config":{"paths":[]}});
        if op == "execute" {
            request["input"]["calls"] = json!([]);
        }
        let out = invoke(&request);
        assert!(out.status.success(), "{:?}", out);
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(result.get("status").is_none());
        assert!(out.stderr.is_empty());
        // Omitted Artifact config never allocates or records.
        assert!(result["result"]["discovery"]["location"].is_null());
        let c = d
            .contracts
            .iter()
            .find(|c| c.id == format!("execute.{op}"))
            .unwrap();
        for name in c.request["required"].as_array().unwrap() {
            let mut bad = request.clone();
            bad.as_object_mut().unwrap().remove(name.as_str().unwrap());
            let rejected = invoke(&bad);
            assert_eq!(rejected.status.code(), Some(2));
            assert!(rejected.stdout.is_empty());
            assert_eq!(error_test::terminal(&rejected.stderr).unwrap()["outcome"], "rejected", "required: {name}");
        }
        let mut explicit = request.clone();
        for (key, schema) in properties(&d, op).as_object().unwrap() {
            if let Some(default) = schema.get("default") {
                explicit["config"][key] = default.clone();
            }
        }
        let explicit_result: Value = serde_json::from_slice(&invoke(&explicit).stdout).unwrap();
        assert_eq!(result, explicit_result);
    }
    let base = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"execute","input":{"calls":[]},"config":{"paths":[]}});
    for (key, bad_value) in [
        ("unknown", json!(true)),
        ("version", json!(2)),
        ("paths", json!([""])),
        ("timeout_seconds", json!(-1)),
        ("timeout_seconds", json!(3601)),
        ("timeout_seconds", Value::Null),
        ("observation", Value::Null),
        ("observation", json!({"socket_path":"relative"})),
        (
            "calls",
            json!([{"id":"x","name":"bad-name","arguments":{}}]),
        ),
        ("calls", json!([{"id":"x","name":"probe","arguments":[]}])),
        (
            "calls",
            json!([{"id":"x","name":"probe","arguments":{}},{"id":"x","name":"probe","arguments":{}}]),
        ),
        ("artifact", json!({"store_root":"/tmp"})),
        ("artifact", json!({"binary":"relative","store_root":"/tmp"})),
    ] {
        let mut request = base.clone();
        match key {
            "version" | "observation" | "unknown" => request[key] = bad_value,
            "calls" => request["input"][key] = bad_value,
            _ => request["config"][key] = bad_value,
        }
        let out = invoke(&request);
        assert_eq!(out.status.code(), Some(2), "{request}");
        assert!(out.stdout.is_empty());
        let result: Value = error_test::terminal(&out.stderr).unwrap();
        assert!(
            result["result"].get("discovery").is_none(),
            "validated before effects: {result}"
        );
    }
    // Durable retention selections are not Execute configuration.
    let out = invoke(&json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"allocate","input":{},"config":{"artifact":{"binary":"/missing-mrc-artifact","store_root":"/missing-store"}}}));
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn duplicate_fields_are_rejected_instead_of_silently_replacing_input() {
    for raw in [
        r#"{"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","version":1,"operation":"execute","input":{"calls":[]},"config":{"paths":[]}}"#,
        r#"{"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"execute","input":{"calls":[]},"config":{"paths":[],"paths":[]}}"#,
        r#"{"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"execute","input":{"calls":[]},"config":{"paths":[]},"output_targets":[{"id":"observation","socket_path":"/tmp/first","socket_path":"/tmp/second","select":{"kinds":["diagnostic"],"components":[]}}]}"#,
    ] {
        let mut child = command().arg("invoke").spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{raw}\n").as_bytes())
            .unwrap();
        let out = bounded(child);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        let result: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(result["code"], "input_invalid");
    }
}

#[test]
fn invalid_owned_configuration_never_invokes_artifact() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("invoked");
    let artifact = temp.path().join("artifact");
    fs::write(
        &artifact,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&artifact, fs::Permissions::from_mode(0o700)).unwrap();
    for op in ["describe", "execute"] {
        for (field, invalid) in [("timeout_seconds", json!(-1)), ("paths", json!([""]))] {
            let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":op,"input":{},"config":{"paths":[],"artifact":{"binary":artifact,"store_root":temp.path().join("store")}}});
            if op == "execute" {
                request["input"]["calls"] = json!([]);
            }
            request["config"][field] = invalid;
            let output = invoke(&request);
            assert_eq!(output.status.code(), Some(2));
            assert!(output.stdout.is_empty());
            let reply: Value = error_test::terminal(&output.stderr).unwrap();
            assert_eq!(reply["code"], "input_invalid");
            assert!(!marker.exists(), "Artifact invoked for {request}");
            assert!(!temp.path().join("store").exists());
        }
    }
}

#[test]
fn zero_timeout_is_the_supported_unlimited_duration_value() {
    let req = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "operation":"describe","input":{},"config":{"paths":[],"timeout_seconds":0}});
    mrc_execute::contract::Request::from_value(req.clone()).unwrap();
    let out = invoke(&req);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
}

#[test]
fn owned_rejections_precede_observer_tools_and_storage() {
    let d = tempfile::tempdir().unwrap();
    let socket = d.path().join("observer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let marker = d.path().join("dependency-ran");
    let tool = d.path().join("dependency");
    fs::write(&tool, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let store = d.path().join("store");
    let base = json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"execute",
        "input":{"calls":[]},"config":{"paths":[tool],"artifact":{"binary":tool,"store_root":store}},
        "output_targets":[{"id":"observation","socket_path":socket,"select":{"kinds":["diagnostic"],"components":[]}}]});
    let mut cases = vec![];
    for (key, value) in [
        ("timeout_seconds", json!(-1)), ("timeout_seconds", json!(null)),
        ("paths", json!(["bad\u{0}path"])),
        ("workspace", json!({"binary":tool,"store_root":store,"artifact_id":"id"})),
        ("artifact", json!({"binary":tool,"store_root":"/bad\u{0}path"})),
    ] {
        let mut bad = base.clone();
        bad["config"][key] = value;
        cases.push(bad);
    }
    for calls in [
        json!([{"id":"a","name":"probe","arguments":[]}]),
        json!([{"id":"a","name":"probe","arguments":{}},{"id":"a","name":"probe","arguments":{}}]),
        json!([{"id":"","name":"probe","arguments":{}}]),
        json!([{"id":"a","name":"bad-name","arguments":{}}]),
    ] {
        let mut bad = base.clone();
        bad["input"]["calls"] = calls;
        cases.push(bad);
    }
    // Zero is the documented no-duration-limit value, not invalid input.
    for (paths, timeout) in [(json!([]), 3601), (json!([""]), 1)] {
        cases.push(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"describe","input":{},
            "config":{"paths":paths,"timeout_seconds":timeout,
                "workspace":{"binary":tool,"store_root":store,"artifact_id":"unused"}},
            "output_targets":[{"id":"observation","socket_path":socket,"select":{"kinds":["diagnostic"],"components":[]}}]}));
    }
    let mut missing = base.clone();
    missing["config"].as_object_mut().unwrap().remove("paths");
    cases.push(missing);
    for bad in cases {
        let expected = mrc_execute::contract::Request::from_value(bad.clone()).unwrap_err();
        let out = invoke(&bad);
        assert_eq!(out.status.code(), Some(2), "accepted {bad}");
        assert!(out.stdout.is_empty());
        let result: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(result["code"], expected.code);
        assert!(!marker.exists(), "dependency invoked for {bad}");
        assert!(!store.exists(), "store created for {bad}");
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
}

#[test]
fn newline_starts_invocation_without_eof_and_framing_is_distinct() {
    let mut child = command().arg("invoke").spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(b"{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"00000000-0000-0000-0000-000000000001\",\"operation\":\"execute\",\"input\":{\"calls\":[]},\"config\":{\"paths\":[]}}\n").unwrap();
    let out = bounded(child); // stdin is still open until exit
    assert!(out.status.success());
    assert!(serde_json::from_slice::<Value>(&out.stdout).unwrap().get("status").is_none());

    let mut child = command().arg("invoke").spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(b"{bad}\n").unwrap();
    let out = bounded(child);
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"], "input_invalid");
    for raw in [b"".as_slice(), b"{}"] {
        let mut child = command().arg("invoke").spawn().unwrap();
        child.stdin.take().unwrap().write_all(raw).unwrap();
        let out = bounded(child);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8(out.stderr).unwrap().contains("input_incomplete"));
    }
}

#[test]
fn bound_cli_and_legacy_rejections_are_nonoperational() {
    let mut exact = command().arg("invoke").spawn().unwrap();
    let mut frame = b"{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"00000000-0000-0000-0000-000000000001\",\"operation\":\"execute\",\"input\":{\"calls\":[]},\"config\":{\"paths\":[]}}".to_vec();
    frame.resize(16_777_216, b' ');
    frame.push(b'\n');
    exact.stdin.as_mut().unwrap().write_all(&frame).unwrap();
    assert!(bounded(exact).status.success());
    let mut child = command().arg("invoke").spawn().unwrap();
    // One byte past the advertised bound; the newline is not needed to reject.
    let raw = vec![b' '; 16_777_217];
    let _ = child.stdin.take().unwrap().write_all(&raw);
    let out = bounded(child);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8(out.stderr).unwrap().contains("input_limit"));
    for args in [vec![], vec!["invoke", "--stream"], vec!["invoke", "extra"], vec!["--observation-socket-path", "/tmp/no"]] {
        let out = bounded(command().args(args).spawn().unwrap());
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
    let out = invoke(&json!({"version":1,"op":"execute","paths":[],"calls":[]}));
    assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"], "input_invalid");
    for id in [json!(""), json!("é".repeat(129)), json!(null)] {
        let out = invoke(&json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"execute",
            "input":{"calls":[]},"config":{"paths":[]},"request_id":id}));
        assert_eq!(error_test::terminal(&out.stderr).unwrap()["code"], "input_invalid");
    }
}

#[test]
fn artifact_adapter_failure_codes_are_advertised() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_mrc-execute"))
        .args(["describe", "--json"]).output().unwrap();
    assert!(output.status.success());
    let discovery: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(discovery["contracts"][0]["execution"]["messages"]["schema"],protocol::report::schema());
    assert_eq!(discovery["contracts"][0]["execution"]["messages"]["streaming"],true);
    assert!(discovery["contracts"][0]["execution"]["messages"].get("max_total_bytes").is_none());
}
