use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};
use tempfile::tempdir;

fn request(value: Value) -> Value {
    let out = session(&["invoke"], format!("{value}\n").as_bytes());
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stderr.is_empty());
    let product: Value = serde_json::from_slice(&out.stdout).unwrap();
    for field in ["status", "error", "warnings", "settlement"] { assert!(product.get(field).is_none()); }
    product
}
fn failure(value: Value, exit: i32) -> (Value, Option<Value>) {
    let out = session(&["invoke"], format!("{value}\n").as_bytes());
    assert_eq!(out.status.code(), Some(exit), "{}", String::from_utf8_lossy(&out.stderr));
    let typed: mrc_discovery_protocol::report::Report = mrc_discovery_protocol::codec::decode(&out.stderr, 8192).unwrap();
    let record = serde_json::to_value(typed).unwrap();
    assert_eq!(record["protocol"], "mrc-message");
    let partial = if out.stdout.is_empty() { None } else {
        let p: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(p["result"]["result_complete"], false); Some(p)
    };
    (record, partial)
}
#[test]
fn executable_allocate_write_index_retrieve_modify_refresh() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("store");
    let allocated = request(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{},"config":{"store_root":root}}));
    let id = allocated["result"]["artifact_id"].clone();
    let dir = std::path::PathBuf::from(allocated["result"]["directory"].as_str().unwrap());
    fs::create_dir_all(dir.join("nested/deep")).unwrap();
    fs::write(dir.join("nested/deep/text"), b"abcdef").unwrap();
    let indexed = request(
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"index","input":{"artifact_id":id},"config":{"store_root":root,"preview":{"exclude_paths":[]}}}),
    );
    assert_eq!(
        indexed["result"]["index"]["entries"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let read = request(
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve","input":{"artifact_id":id,"relative_path":"nested/deep/text","offset":1,"max_bytes":3},"config":{"store_root":root}}),
    );
    assert_eq!(
        STANDARD
            .decode(read["result"]["data"].as_str().unwrap())
            .unwrap(),
        b"bcd"
    );
    assert_eq!(read["result"]["truncated"], true);
    fs::write(dir.join("nested/deep/text"), b"changed").unwrap();
    fs::write(dir.join("added"), b"new").unwrap();
    let refreshed = request(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"refresh","input":{"artifact_id":id},"config":{"store_root":root}}));
    assert_eq!(
        refreshed["result"]["index"]["entries"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}
#[test]
fn malformed_first_frame_rejects_without_processing_second() {
    let temp = tempdir().unwrap(); let root = temp.path().join("never");
    let valid = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate",
        "input":{},"config":{"store_root":root}});
    let out = session(&["invoke"], format!("not json\n{valid}\n").as_bytes());
    assert_eq!(out.status.code(), Some(2)); assert!(out.stdout.is_empty());
    let record: Value = error_test::terminal(&out.stderr).unwrap();
    assert_eq!(record["code"], "invalid_json"); assert!(!root.exists());
}
#[test]
fn unknown_and_cross_operation_fields_and_traversal_rejected() {
    let temp = tempdir().unwrap();
    let allocated = request(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{},"config":{"store_root":temp.path()}}));
    let id = allocated["result"]["artifact_id"].clone();
    for value in [
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{"artifact_id":id},"config":{"store_root":temp.path()}}),
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"index","input":{"artifact_id":id},"config":{"store_root":temp.path(),"preview":{"bogus":1}}}),
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve","input":{"artifact_id":id,"relative_path":"../secret","offset":0,"max_bytes":10},"config":{"store_root":temp.path()}}),
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve","input":{"artifact_id":id,"relative_path":{"base64":"Li4vZXNjYXBl"},"offset":0,"max_bytes":10},"config":{"store_root":temp.path()}}),
    ] {
        assert_eq!(failure(value, 2).0["outcome"], "rejected");
    }
}

fn session(args: &[&str], input: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-artifact"))
        .args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // Invalid argv/oversize can stop reading before the writer finishes.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}
#[test]
fn one_shot_starts_without_eof_and_ignores_later_frames() {
    let temp = tempdir().unwrap(); let root = temp.path().join("first");
    let second = temp.path().join("second");
    let request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate",
        "request_id":"correlation","input":{},"config":{"store_root":root}});
    let extra = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate",
        "input":{},"config":{"store_root":second}});
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-artifact"))
        .arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    write!(child.stdin.as_mut().unwrap(), "{request}\n{extra}\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline { child.kill().unwrap(); panic!("invoke waited for EOF"); }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let out = child.wait_with_output().unwrap(); assert!(out.status.success());
    assert_eq!(out.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["request_id"], "correlation"); assert!(root.exists()); assert!(!second.exists());
}
#[test]
fn eof_and_oversize_are_rejections() {
    let temp = tempdir().unwrap(); let root = temp.path().join("never-created");
    let request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate",
        "input":{},"config":{"store_root":root}}).to_string();
    for args in [vec!["invoke"], vec!["invoke", "--stream"]] {
        let out = session(&args, request.as_bytes());
        assert_eq!(out.status.code(), Some(2)); assert!(out.stdout.is_empty()); assert!(!root.exists());
        let mut oversized = request.as_bytes().to_vec(); oversized.resize(65_537, b' ');
        oversized.push(b'\n'); oversized.extend(format!("{request}\n").as_bytes());
        let out = session(&args, &oversized);
        assert_eq!(out.status.code(), Some(2)); assert!(out.stdout.is_empty()); assert!(!root.exists());
    }
    assert_eq!(session(&["invoke"], b"").status.code(), Some(2));
    assert_eq!(session(&["invoke", "--stream"], b"").status.code(), Some(2));
    let mut exact = request.into_bytes(); exact.resize(65_536, b' '); exact.push(b'\n');
    let out = session(&["invoke"], &exact); assert!(out.status.success()); assert!(root.exists());
}
#[test]
fn complete_invalid_frames_omit_unadmitted_ids_and_cannot_create_storage() {
    let temp = tempdir().unwrap(); let root = temp.path().join("never-created");
    for request in [json!({"version":1,"op":"allocate","store_root":root}),
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","request_id":"valid",
            "input":{},"config":{}})] {
        let out = session(&["invoke"], format!("{request}\n").as_bytes());
        assert_eq!(out.status.code(), Some(2)); assert!(out.stdout.is_empty());
        let reply: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(reply["outcome"], "rejected"); assert!(!root.exists());
        assert!(reply.get("request_id").is_none());
    }
    for input in [b"\n".as_slice(), b"{broken}\n", b"\xff\n", b"{} {}\n"] {
        let out = session(&["invoke"], input); assert_eq!(out.status.code(), Some(2)); assert!(out.stdout.is_empty());
        let reply: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(reply["outcome"], "rejected"); assert!(reply.get("request_id").is_none());
    }
}
#[test]
fn invalid_cli_has_no_operational_effects() {
    let temp = tempdir().unwrap(); let root = temp.path().join("never-created");
    let input = format!("{}\n", json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
        "operation":"allocate","input":{},"config":{"store_root":root}}));
    for args in [vec![], vec!["--describe"], vec!["--stream"], vec!["invoke", "--unknown"],
        vec!["--observation-socket-path", "/tmp/socket"], vec!["describe"], vec!["describe", "--json", "extra"]] {
        let out = session(&args, input.as_bytes()); assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty()); assert!(!root.exists());
    }
}
#[test]
fn duplicate_keys_are_rejected_before_storage_effects() {
    let temp = tempdir().unwrap(); let root = temp.path().join("never-created");
    for frame in [
        format!(r#"{{"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","operation":"allocate","input":{{}},"config":{{"store_root":{root:?}}}}}"#),
        format!(r#"{{"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{{}},"config":{{"store_root":{root:?},"store_root":{root:?}}}}}"#),
        format!(r#"{{"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{{}},"config":{{"store_root":{root:?},"store\u005froot":{root:?}}}}}"#),
    ] {
        let out = session(&["invoke"], format!("{frame}\n").as_bytes());
        assert_eq!(out.status.code(), Some(2)); assert!(out.stdout.is_empty());
        let reply: Value = error_test::terminal(&out.stderr).unwrap();
        assert_eq!(reply["outcome"], "rejected"); assert_eq!(reply["code"], "invalid_json");
        assert!(!root.exists());
    }
}

#[test]
fn required_storage_and_tool_failures_are_stderr_errors_with_partial_evidence() {
    let temp = tempdir().unwrap();
    let allocated = request(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate",
        "input":{},"config":{"store_root":temp.path()}}));
    let id = allocated["result"]["artifact_id"].clone();
    let content = std::path::Path::new(allocated["result"]["directory"].as_str().unwrap());
    for operation in ["retrieve", "artifact_retrieve"] {
        let mut input = json!({"artifact_id":id,"relative_path":"missing","offset":0,"max_bytes":10});
        let config = if operation == "artifact_retrieve" {
            input["store_root"] = json!(temp.path()); json!({})
        } else { json!({"store_root":temp.path()}) };
        let (result, partial) = failure(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":operation,
            "request_id":"failed-read","input":input,"config":config}), 1);
        assert_eq!(result["outcome"], "failed"); assert!(partial.is_none());
        assert_eq!(result["request_id"], "failed-read");
        assert_eq!(result["code"], "io_error");
        assert!(result.get("settlement").is_none());
        assert!(result.get("result").is_none());
    }
    fs::write(content.parent().unwrap().join("symlinks.json"), b"not metadata").unwrap();
    let (result, partial) = failure(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"index",
        "input":{"artifact_id":id},"config":{"store_root":temp.path()}}), 1);
    assert_eq!(result["outcome"], "failed");
    assert_eq!(result["code"], "metadata_invalid");
    assert_eq!(partial.unwrap()["result"]["index_published"], false);
}

#[test]
fn oversized_index_response_preserves_published_metadata_and_later_process_can_retrieve() {
    let temp = tempdir().unwrap();
    let allocated = request(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate",
        "input":{},"config":{"store_root":temp.path()}}));
    let id = allocated["result"]["artifact_id"].clone();
    let content = std::path::PathBuf::from(allocated["result"]["directory"].as_str().unwrap());
    // A real index exceeding the response bound but fitting the separately declared
    // metadata bound. Long shared prefixes keep the fixture's file count modest.
    let mut nested = content.clone();
    for _ in 0..15 {
        nested.push("p".repeat(240)); fs::create_dir(&nested).unwrap();
    }
    for i in 0..4800 { fs::write(nested.join(format!("f{i:04}")), b"").unwrap(); }
    fs::write(content.join("page"), b"exact retained bytes").unwrap();
    let socket = temp.path().join("overflow-observer.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let index = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"index","request_id":"overflow",
        "input":{"artifact_id":id},"config":{"store_root":temp.path()},"output_targets":[{"id":"observation","socket_path":socket,"select":{"kinds":["diagnostic"],"components":[]}}]});
    let retrieve = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"retrieve",
        "input":{"artifact_id":id,"relative_path":"page","offset":0,"max_bytes":100},"config":{"store_root":temp.path()}});
    let (record, partial) = failure(index, 1);
    let replies = [partial.unwrap(), request(retrieve)];
    let (connection, _) = listener.accept().unwrap();
    connection.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    use std::io::{BufRead, BufReader};
    let observations: Vec<Value> = BufReader::new(connection).lines().map(|line|
        serde_json::from_str(&line.unwrap()).unwrap()).collect();
    // Only diagnostic is selected: started and outcome. Error is not selected.
    assert_eq!(observations.len(), 2, "{observations:?}");
    assert!(observations.iter().any(|v| v["values"][""]["status"] == "limit"));
    assert_eq!(replies.len(), 2);
    assert!(serde_json::to_vec(&replies[0]).unwrap().len() <= mrc_artifact::contracts::MAX_RESPONSE_BYTES);
    assert_eq!(record["outcome"], "limit");
    assert_eq!(replies[0]["request_id"], "overflow");
    assert_eq!(record["code"], "response_limit");
    let summary = &replies[0]["result"];
    assert_eq!(summary["operation_status"], "completed");
    assert_eq!(summary["operation"], "index");
    assert_eq!(summary["artifact_id"], id);
    assert_eq!(summary["index_published"], true);
    assert_eq!(summary["index_complete"], true);
    assert_eq!(summary["entries_observed"], 4816);
    assert_eq!(summary["result_complete"], false);
    assert!(summary.get("index").is_none());
    assert!(summary.get("recoverable").is_none());
    let bytes = fs::read(content.parent().unwrap().join("index.json")).unwrap();
    assert!(bytes.len() > mrc_artifact::contracts::MAX_RESPONSE_BYTES);
    let saved: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(saved["entries"].as_array().unwrap().len(), 4816);
    assert_eq!(saved["complete"], true);
    assert_eq!(STANDARD.decode(replies[1]["result"]["data"].as_str().unwrap()).unwrap(), b"exact retained bytes");
}
