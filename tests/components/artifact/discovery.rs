//! Focused executable discovery regressions; no sibling implementation calls.
use mrc_artifact::{
    contracts,
    protocol::{Operation, Invocation, InvocationOperation},
};
use mrc_discovery_protocol::{Contract, Discovery};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::net::UnixListener,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn discover() -> Discovery {
    let out = Command::new(env!("CARGO_BIN_EXE_mrc-artifact"))
        .args(["describe", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    assert_eq!(out.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    assert_eq!(out.stdout.last(), Some(&b'\n'));
    mrc_discovery_protocol::codec::decode(&out.stdout, out.stdout.len()).unwrap()
}
fn contract<'a>(discovery: &'a Discovery, id: &str) -> &'a Contract {
    discovery.contracts.iter().find(|c| c.id == id).unwrap()
}
fn sensitive_properties(schema: &Value) {
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for field in properties.values() {
            assert!(field["x-mrc-sensitive"].is_boolean(), "{field}");
        }
    }
    match schema {
        Value::Object(obj) => {
            for value in obj.values() {
                sensitive_properties(value);
            }
        }
        Value::Array(values) => {
            for value in values {
                sensitive_properties(value);
            }
        }
        _ => {}
    }
}
#[test]
fn full_advertisement_and_distinct_tool_projection() {
    let d = discover();
    assert_eq!(d.discovery_version, 2);
    assert_eq!(d.component.id, "mrc-artifact");
    assert_eq!(d.component.executable, "mrc-artifact");
    let mut operations: Vec<_> = d.contracts.iter()
        .filter(|c| c.invocation == ["invoke"])
        .map(|c| c.request["properties"]["operation"]["const"].as_str().unwrap())
        .collect();
    operations.sort_unstable();
    assert_eq!(operations, ["allocate", "append", "artifact_retrieve", "artifact_retrieve_many", "describe_tools", "index", "refresh", "retrieve"]);
    assert_eq!(d.contracts.len(), 11);
    for entry in &d.contracts {
        if entry.invocation != ["invoke"] {
            assert!(entry.execution.is_none(), "{}", entry.id);
        } else {
            assert!(entry.execution.as_ref().unwrap().budgets.cleanup_ms.is_none());
        }
    }
    for op in ["allocate", "index", "refresh", "retrieve"] {
        let c = contract(&d, &format!("artifact.{op}"));
        assert_eq!(c.invocation, ["invoke"]);
        assert_eq!(c.transport, "stdin-json-lines-one-shot");
        assert_eq!(c.max_input_bytes, 65536);
        assert_eq!(c.configuration_location, "request");
        assert_eq!(c.request["properties"]["operation"]["const"], op);
        assert_eq!(c.request["additionalProperties"], false);
        assert_eq!(c.configuration["properties"]["config"], c.request["properties"]["config"]);
        sensitive_properties(&c.request);
    }
    assert!(d.contracts.iter().all(|c| !c.invocation.iter().any(|a| a == "--stream")));
    let index = &contract(&d, "artifact.index").request;
    assert_eq!(index["properties"]["config"]["properties"]["preview"]["default"], Value::Null);
    let tool = contract(&d, "artifact.tool-retrieve");
    assert_eq!(tool.request["properties"]["output_targets"]["default"],json!([]));
    assert_eq!(tool.request["properties"]["output_targets"]["items"]["properties"]["socket_path"]["x-mrc-sensitive"], true);
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-artifact"))
        .arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{}", json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
        "operation":"describe_tools","input":{},"config":{}})).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let ad: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ad["result"]["tools"][0]["name"], "artifact_retrieve");
    assert_eq!(ad["result"]["tools"][0]["parameters"], tool.request["properties"]["input"]);
    let batch = contract(&d, "artifact.tool-retrieve-many");
    assert_eq!(ad["result"]["tools"].as_array().unwrap().len(), 2);
    assert_eq!(ad["result"]["tools"][1]["name"], "artifact_retrieve_many");
    assert_eq!(ad["result"]["tools"][1]["parameters"], batch.request["properties"]["input"]);
    let items = &batch.request["properties"]["input"]["properties"]["items"];
    assert_eq!(items["minItems"],1);
    assert_eq!(items["maxItems"],contracts::TOOL_MAX_BATCH_ITEMS);
    assert_eq!(items["items"],tool.request["properties"]["input"]);
    sensitive_properties(&batch.request);
    assert_eq!(contract(&d, "artifact.discovery").invocation, ["describe", "--json"]);

}

#[test]
fn declared_bounds_defaults_and_validation_agree() {
    let d = discover();
    let limits = &contract(&d, "artifact.index").request["x-mrc-filesystem-limits"];
    assert_eq!(limits["accumulation_bytes"], contracts::MAX_ACCUMULATION_BYTES);
    assert_eq!(limits["metadata_bytes"], contracts::MAX_METADATA_BYTES);
    assert!(limits["accumulation_accounting"].as_str().unwrap().contains("metadata_limit"));
    let retrieve = &contract(&d, "artifact.retrieve").request;
    let props = &retrieve["properties"]["input"]["properties"];
    let max = props["max_bytes"]["maximum"].as_u64().unwrap();
    let offset_max = props["offset"]["maximum"].as_u64().unwrap();
    let request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve","input":{"artifact_id":"00000000-0000-4000-8000-000000000001","relative_path":"nested/a","offset":offset_max,"max_bytes":max},"config":{"store_root":"/not-inspected"}});
    let parse = |value: &Value| Invocation::parse(&serde_json::to_vec(value).unwrap()).map(|i| {
        let InvocationOperation::Storage(r) = i.operation else { panic!("expected storage") }; r
    });
    assert!(parse(&request).is_ok());
    for (field, invalid) in [
        ("max_bytes", json!(max + 1)),
        ("max_bytes", json!(0)),
        ("offset", json!(offset_max + 1)),
        ("store_root", json!("relative")),
        ("artifact_id", json!("not-an-id")),
        ("version", json!(2)),
        ("relative_path", json!("../outside")),
        ("relative_path", json!({"base64":"Li4vYQ=="})),
    ] {
        let mut r = request.clone();
        if field == "version" { r[field] = invalid; }
        else if field == "store_root" { r["config"][field] = invalid; }
        else { r["input"][field] = invalid; }
        assert!(parse(&r).is_err(), "accepted invalid {field}");
    }
    for field in retrieve["required"].as_array().unwrap() {
        let mut r = request.clone();
        r.as_object_mut().unwrap().remove(field.as_str().unwrap());
        assert!(parse(&r).is_err());
        assert!(retrieve["properties"][field.as_str().unwrap()].get("default").is_none());
    }
    for section in ["input", "config"] {
        for field in retrieve["properties"][section]["required"].as_array().unwrap() {
            let mut r = request.clone();
            r[section].as_object_mut().unwrap().remove(field.as_str().unwrap());
            assert!(parse(&r).is_err(), "missing {section}.{field}");
            assert!(retrieve["properties"][section]["properties"][field.as_str().unwrap()]
                .get("default").is_none());
        }
    }
    let mut unknown = request.clone();
    unknown["extra"] = json!(true);
    assert!(parse(&unknown).is_err());
    for op in ["index", "refresh"] {
        let base = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":op,"input":{"artifact_id":request["input"]["artifact_id"]},"config":{"store_root":"/not-inspected"}});
        let r = parse(&base).unwrap();
        assert!(matches!(
            r.operation,
            Operation::Index { preview: None, .. } | Operation::Refresh { preview: None, .. }
        ));
        let mut r = base.clone();
        r["config"]["preview"] = json!({});
        let parsed = parse(&r).unwrap();
        match parsed.operation {
            Operation::Index {
                preview: Some(p), ..
            }
            | Operation::Refresh {
                preview: Some(p), ..
            } => assert!(p.exclude_paths.is_empty()),
            _ => panic!("preview should be enabled"),
        }
        let c = contract(&d, &format!("artifact.{op}"));
        assert_eq!(
            c.request["properties"]["config"]["properties"]["preview"]["anyOf"][0]["properties"]["exclude_paths"]["default"],
            json!([])
        );
        r["config"]["preview"] = json!({"exclude_paths":["../outside"]});
        assert!(parse(&r).is_err());
        r["config"]["preview"] = Value::Null;
        assert!(parse(&r).is_ok());
    }
    // Only Input supplies defaults; typed Core values do not repeat that policy.
    let mut normalized = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"index",
        "input":{"artifact_id":request["input"]["artifact_id"]},"config":{"store_root":"/not-inspected","preview":{}}});
    mrc_wire_artifact::artifact::normalize_request(&mut normalized).unwrap();
    let defaults: mrc_artifact::index::PreviewOptions = serde_json::from_value(normalized["config"]["preview"].take()).unwrap();
    assert!(defaults.exclude_paths.is_empty());
    let mut decimal = request.clone();
    decimal["input"]["offset"] = json!(0.0);
    assert!(parse(&decimal).is_err());
    assert_eq!(
        props["offset"]["x-mrc-runtime-constraints"][0]["id"],
        "artifact.integer-token"
    );
    let tool_max = contract(&d, "artifact.tool-retrieve").request["properties"]["input"]["properties"]["max_bytes"]["maximum"].as_u64().unwrap();
    assert_eq!(tool_max, 4096);
    let mut args = request["input"].clone();
    args["store_root"] = request["config"]["store_root"].clone();
    args["max_bytes"] = json!(tool_max);
    assert!(mrc_wire_artifact::artifact::retrieval_arguments(true).normalize(&mut args).is_ok());
    // Begin each normalization at the wire boundary, not already-normalized paths.
    let mut oversized = request["input"].clone();
    oversized["store_root"] = request["config"]["store_root"].clone();
    oversized["max_bytes"] = json!(tool_max + 1);
    assert!(mrc_wire_artifact::artifact::retrieval_arguments(true).normalize(&mut oversized).is_err());
    for value in [json!({"socket_path":"relative"}), json!({"socket_path":"/bad\u{0}path"}),
        Value::Null, json!({"socket_path":"/ok","unknown":1})] {
        let tool = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"describe_tools",
            "input":{},"config":{},"observation":value});
        assert!(Invocation::parse(&serde_json::to_vec(&tool).unwrap()).is_err());
    }

}

#[test]
fn discovery_is_stdin_and_dependency_free_with_no_effects() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("observer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let root = dir.path().join("must-not-exist");
    let cases: Vec<(Vec<&str>, bool)> = vec![
        (vec!["describe", "--json"], true),
        (vec!["describe"], false),
        (vec!["describe", "--json", "extra"], false),
        (vec!["--json", "describe"], false),
        (
            vec![
                "describe",
                "--json",
                "--observation-socket-path",
                socket.to_str().unwrap(),
            ],
            false,
        ),
        (
            vec![
                "--observation-socket-path",
                socket.to_str().unwrap(),
                "describe",
                "--json",
            ],
            false,
        ),
    ];
    for (args, success) in cases {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-artifact"))
            .args(args)
            .current_dir(dir.path())
            .env_clear()
            .env("PATH", "/no-executables")
            .env("HOME", dir.path().join("no-home"))
            .env("OBSERVATION_SOCKET_PATH", &socket)
            .env("TOKEN", "must-not-advertise-this")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let line = format!(
            "{}\n",
            json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{},"config":{"store_root":root}})
        );
        // Leave stdin OPEN. Discovery must terminate without consuming it or EOF.
        let _ = child.stdin.as_mut().unwrap().write_all(line.as_bytes());
        // Drain discovery output while stdin stays open; a schema larger than a
        // pipe buffer must not be mistaken for waiting on request input.
        let mut stdout = child.stdout.take().unwrap();
        let output = std::thread::spawn(move || {
            let mut bytes = Vec::new(); stdout.read_to_end(&mut bytes).unwrap(); bytes
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                panic!("discovery waited for stdin");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let out = child.wait_with_output().unwrap();
        let stdout = output.join().unwrap();
        assert_eq!(out.status.success(), success);
        assert!(!root.exists());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(!String::from_utf8_lossy(&stdout).contains("must-not-advertise-this"));
        if !success {
            assert!(stdout.is_empty());
        }
    }
}

#[test]
fn input_normalizes_exact_paths_once_and_keeps_metadata_wire_shapes() {
    let id = "00000000-0000-4000-8000-000000000000";
    let parse = |value: Value| {
        let i = Invocation::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        let InvocationOperation::Storage(r) = i.operation else { panic!("expected storage") }; r
    };
    let request = parse(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve","input":{"artifact_id":id,"relative_path":{"base64":"bmFtZS3/"},"offset":0,"max_bytes":1},"config":{"store_root":"/tmp/artifacts"}}));
    match request.operation {
        Operation::Retrieve { relative_path, offset, max_bytes, .. } => {
            assert_eq!(relative_path.as_bytes(), b"name-\xff");
            assert_eq!((offset, max_bytes), (0, 1));
            assert_eq!(serde_json::to_value(relative_path).unwrap(), json!({"base64":"bmFtZS3/"}));
        }
        _ => panic!("expected retrieval"),
    }
    let request = parse(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"index","input":{"artifact_id":id},"config":{"store_root":"/tmp/artifacts","preview":{"exclude_paths":["private",{"base64":"bmFtZS3/"}]}}}));
    match request.operation {
        Operation::Index { preview: Some(preview), .. } => {
            assert_eq!(preview.exclude_paths[0].as_bytes(), b"private");
            assert_eq!(preview.exclude_paths[1].as_bytes(), b"name-\xff");
            assert_eq!(serde_json::to_value(preview).unwrap(),
                json!({"exclude_paths":["private",{"base64":"bmFtZS3/"}]}));
        }
        _ => panic!("expected index"),
    }
    // The owned byte representation is not another accepted wire representation.
    let request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve","input":{"artifact_id":id,"relative_path":[97],"offset":0,"max_bytes":1},"config":{"store_root":"/tmp/artifacts"}});
    assert!(Invocation::parse(&serde_json::to_vec(&request).unwrap()).is_err());
    let request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{},"config":{"store_root":"/tmp/invalid\0"}});
    assert!(Invocation::parse(&serde_json::to_vec(&request).unwrap()).is_err());
}

#[test]
fn response_schemas_and_serialized_bounds_are_advertised_for_every_invocation() {
    let d = discover();
    for c in d.contracts.iter().filter(|c| c.max_input_bytes != 0) {
        assert_eq!(c.max_output_bytes, Some(contracts::MAX_RESPONSE_BYTES as u64));
        let response = c.response.as_ref().expect("advertised response schema");
        assert_eq!(response["properties"]["protocol"], mrc_discovery_protocol::schemas::product()["properties"]["protocol"]);
        assert_eq!(response["additionalProperties"], false);
        assert_eq!(response["x-mrc-max-bytes"], contracts::MAX_RESPONSE_BYTES);
        assert_eq!(c.execution.as_ref().unwrap().messages.schema,mrc_discovery_protocol::report::schema());
        let branches = response["properties"]["result"]["anyOf"].as_array().unwrap();
        let overflow = branches.last().unwrap()["anyOf"].as_array().unwrap().last().unwrap();
        assert_eq!(overflow["properties"]["result_complete"]["const"], false);
        assert_eq!(overflow["properties"]["omitted_payloads"]["const"], json!(["operation_result"]));
        for field in ["status", "error", "warnings", "settlement"] { assert!(response["properties"].get(field).is_none()); }
    }
    let index = contract(&d, "artifact.index").response.as_ref().unwrap();
    let normal = &index["properties"]["result"]["anyOf"][0];
    assert!(normal["properties"]["index"]["properties"]["issues"]["items"]["required"]
        .as_array().unwrap().contains(&json!("code")));
    assert_eq!(normal["properties"]
        ["index"]["properties"]["complete"]["const"], true);
    for (id, limit) in [("artifact.retrieve", contracts::MAX_READ_BYTES),
        ("artifact.tool-retrieve", contracts::TOOL_MAX_READ_BYTES)] {
        let response = contract(&d, id).response.as_ref().unwrap();
        assert_eq!(response["properties"]["result"]["anyOf"][0]["properties"]["bytes_read"]["maximum"], limit);
        assert_eq!(response["properties"]["result"]["anyOf"][0]["properties"]["read_error"]["type"], "null");
    }
}
