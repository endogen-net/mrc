use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Public executable tool protocol, no sibling implementation calls.
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};
fn invoke(request: Value) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mrc-artifact"));
    command.arg("invoke");
    let mut child = command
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
    let result = child.wait_with_output().unwrap();
    if result.status.success() {
        assert!(result.stderr.is_empty()); serde_json::from_slice(&result.stdout).unwrap()
    } else {
        assert!([Some(1), Some(2)].contains(&result.status.code()));
        assert!(result.stdout.is_empty()); error_test::terminal(&result.stderr).unwrap()
    }
}
#[test]
fn tool_description_paging_missing_and_no_follow_paths() {
    let description = invoke(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
        "operation":"describe_tools","input":{},"config":{}}));
    let d = &description["result"]["tools"][0];
    assert_eq!(d["name"], "artifact_retrieve");
    assert_eq!(d["parameters"]["properties"]["max_bytes"]["maximum"], 4096);
    let dir = tempfile::tempdir().unwrap();
    let allocation = invoke(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{},"config":{"store_root":dir.path()}}));
    let id = &allocation["result"]["artifact_id"];
    let content = std::path::PathBuf::from(allocation["result"]["directory"].as_str().unwrap());
    let bytes: Vec<_> = (0..5000).map(|i| (i % 256) as u8).collect();
    std::fs::write(content.join("bytes"), &bytes).unwrap();
    std::os::unix::fs::symlink("bytes", content.join("link")).unwrap();
    let read = |path: &str, offset: usize, max: usize| {
        invoke(
            json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"request_id":"read","operation":"artifact_retrieve","config":{},"input":{"store_root":dir.path(),"artifact_id":id,"relative_path":path,"offset":offset,"max_bytes":max}}),
        )
    };
    let first = read("bytes", 0, 4096);
    assert_eq!(first["request_id"], "read");
    assert!(first.get("status").is_none());
    assert_eq!(first["result"]["eof"], false);
    assert_eq!(first["result"]["truncated"], true);
    let last = read("bytes", 4096, 4096);
    assert_eq!(last["result"]["eof"], true);
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut actual = STANDARD
        .decode(first["result"]["data"].as_str().unwrap())
        .unwrap();
    actual.extend(
        STANDARD
            .decode(last["result"]["data"].as_str().unwrap())
            .unwrap(),
    );
    assert_eq!(actual, bytes);
    for path in ["missing", "link"] {
        let r = read(path, 0, 10);
        assert_eq!(r["outcome"], "failed");
        assert!(r.get("result").is_none());
    }
    assert_eq!(read("../outside", 0, 10)["outcome"], "rejected");
    assert_eq!(read("bytes", 0, 4097)["outcome"], "rejected");
}

#[test]
fn tool_invoke_rejects_the_old_request_form() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-artifact"))
        .arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    child.stdin.take().unwrap().write_all(
        b"{\"version\":1,\"call_id\":\"old\",\"name\":\"artifact_retrieve\",\"arguments\":{}}\n"
    ).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2)); assert!(output.stdout.is_empty());
    let response: Value = error_test::terminal(&output.stderr).unwrap();
    assert_eq!(response["code"], "invalid_request");
}

#[test]
fn tool_owned_rejections_have_no_observer_or_storage_effects() {
    use std::os::unix::net::UnixListener;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("never-created");
    let socket = dir.path().join("observer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"artifact_retrieve",
        "request_id":"c","input":{"store_root":root,
            "artifact_id":"00000000-0000-4000-8000-000000000000",
            "relative_path":"file","offset":0,"max_bytes":1},"config":{},
        "output_targets":[{"id":"observation","socket_path":socket,"select":{"kinds":["diagnostic"],"components":[]}}]});
    let mut cases = Vec::new();
    for (field, value) in [("relative_path", json!({"base64":"Li4vYmFk"})),
        ("max_bytes", json!(0)), ("store_root", json!("/tmp/bad\0"))] {
        let mut request = base.clone();
        request["input"][field] = value;
        cases.push(request);
    }
    let mut request = base.clone();
    request["input"].as_object_mut().unwrap().remove("offset");
    cases.push(request);
    let mut request = base.clone();
    request["config"] = json!({"capture_directory":"relative"});
    cases.push(request);
    let mut request = base;
    request["request_id"] = json!("é".repeat(129));
    cases.push(request);
    for request in cases {
        let response = invoke(request);
        assert_eq!(response["outcome"], "rejected");
        assert!(!root.exists());
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
}

#[test]
fn tool_and_storage_retrieve_the_same_nonutf8_path_bytes() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let a = invoke(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"allocate","input":{},"config":{"store_root":root}}));
    let content = std::path::Path::new(a["result"]["directory"].as_str().unwrap());
    std::fs::write(content.join(std::ffi::OsStr::from_bytes(b"name-\xff")), [0, 255, 1]).unwrap();
    let args = json!({"store_root":root,"artifact_id":a["result"]["artifact_id"],
        "relative_path":{"base64":"bmFtZS3/"},"offset":1,"max_bytes":2});
    let tool = invoke(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
        "operation":"artifact_retrieve","input":args,"config":{},"request_id":"bytes"}));
    let mut storage_args = args.as_object().unwrap().clone();
    let root = storage_args.remove("store_root").unwrap();
    let storage = invoke(json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,
        "operation":"retrieve","input":storage_args,"config":{"store_root":root}}));
    assert_eq!(tool["result"], storage["result"]);
    assert_eq!(tool["result"]["bytes_read"], 2);
    use base64::{Engine, engine::general_purpose::STANDARD};
    assert_eq!(STANDARD.decode(tool["result"]["data"].as_str().unwrap()).unwrap(), [255, 1]);
}
