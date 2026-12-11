use mrc_discovery_protocol as error_test_wire;
#[path="../../support/reports.rs"]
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

fn batch(items: Value) -> Value {
    invoke(json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
        "request_id":"batch","operation":"artifact_retrieve_many","input":{"items":items},"config":{}}))
}
fn fixture() -> (tempfile::TempDir, Value, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let a = invoke(json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
        "operation":"allocate","input":{},"config":{"store_root":dir.path()}}));
    let content = std::path::PathBuf::from(a["result"]["directory"].as_str().unwrap());
    let args = json!({"store_root":dir.path(),"artifact_id":a["result"]["artifact_id"],"relative_path":"text","offset":0,"max_bytes":4096});
    (dir,args,content)
}
#[test]
fn batch_one_twelve_order_duplicates_and_exact_objects() {
    let (_dir,args,content) = fixture();
    let text = "Readable 界\n\"quote\"";
    std::fs::write(content.join("text"),text).unwrap();
    std::fs::write(content.join("protocol.stdout"),"{\"result\":{\"stdout\":\"not the sibling file\"}}\n").unwrap();
    std::fs::write(content.join("stdout.bin"),"wrong object").unwrap();
    let one = batch(json!([args]));
    assert_eq!(one["request_id"],"batch");
    assert_eq!(one["result"]["complete"],true);
    assert_eq!(one["result"]["items"][0]["data"],text);
    for i in 0..12 {std::fs::write(content.join(format!("range-{i}")),format!("value {i}")).unwrap();}
    let order = [11,3,3,0,9,1,7,5,8,2,10,4];
    let items:Vec<_> = order.iter().map(|i| {let mut r=args.clone();r["relative_path"]=json!(format!("range-{i}"));r}).collect();
    let response = batch(json!(items));
    let rows = response["result"]["items"].as_array().unwrap();
    assert_eq!(rows.len(),12);
    for (position,(row,i)) in rows.iter().zip(order).enumerate() {
        assert_eq!(row["position"],position);assert_eq!(row["artifact_id"],args["artifact_id"]);
        assert_eq!(row["offset"],0);assert_eq!(row["data"],format!("value {i}"));
        assert_eq!(row["bytes_read"],format!("value {i}").len());
        assert_eq!(row["encoding"],"utf8");assert_eq!(row["read_error"],Value::Null);
        assert_eq!(row["eof"],true);assert_eq!(row["truncated"],false);
    }
    let mut exact = args;exact["relative_path"]=json!("protocol.stdout");
    assert_eq!(batch(json!([exact]))["result"]["items"][0]["data"],std::fs::read_to_string(content.join("protocol.stdout")).unwrap());
}
#[test]
fn batch_mixed_failures_empty_and_nonutf8_paths() {
    use base64::{Engine,engine::general_purpose::STANDARD};
    use std::os::unix::ffi::OsStrExt;
    let (_dir,args,content) = fixture();
    std::fs::write(content.join("text"),"").unwrap();
    std::fs::write(content.join(std::ffi::OsStr::from_bytes(b"nonutf-\xff")),[0xff,0,1]).unwrap();
    std::os::unix::fs::symlink("text",content.join("link")).unwrap();
    std::fs::create_dir(content.join("directory")).unwrap();
    let mut items=vec![args.clone()];
    for path in [json!("missing"),json!("link"),json!("directory"),json!({"base64":STANDARD.encode(b"nonutf-\xff")})] {
        let mut r=args.clone();r["relative_path"]=path;items.push(r);
    }
    let response=batch(json!(items));let r=&response["result"];
    assert_eq!(r["complete"],false);assert_eq!(r["requested_items"],5);
    assert_eq!(r["items"][0]["data"],"");assert_eq!(r["items"][0]["eof"],true);
    for i in 1..4 {
        assert!(r["items"][i]["read_error"]["code"].is_string());
        assert_eq!(r["items"][i]["data"],Value::Null);assert_eq!(r["items"][i]["eof"],Value::Null);
    }
    assert_eq!(r["items"][4]["encoding"],"base64");
    assert_eq!(STANDARD.decode(r["items"][4]["data"].as_str().unwrap()).unwrap(),[255,0,1]);
}
#[test]
fn batch_split_character_binary_and_paging() {
    use base64::{Engine,engine::general_purpose::STANDARD};
    let (_dir,args,content)=fixture();std::fs::write(content.join("text"),"界x").unwrap();
    let mut split=args.clone();split["max_bytes"]=json!(1);
    let first=batch(json!([split]))["result"]["items"][0].clone();
    assert_eq!(first["encoding"],"base64");assert_eq!(first["eof"],false);assert_eq!(first["truncated"],true);
    let mut next=args.clone();next["offset"]=json!(first["offset"].as_u64().unwrap()+first["bytes_read"].as_u64().unwrap());
    let last=batch(json!([next]))["result"]["items"][0].clone();
    let mut bytes=STANDARD.decode(first["data"].as_str().unwrap()).unwrap();bytes.extend(STANDARD.decode(last["data"].as_str().unwrap()).unwrap());
    assert_eq!(bytes,"界x".as_bytes());assert_eq!(last["eof"],true);
    std::fs::write(content.join("text"),vec![0;4097]).unwrap();
    let first=batch(json!([args.clone()]))["result"]["items"][0].clone();assert_eq!(first["bytes_read"],4096);
    let mut next=args;next["offset"]=json!(4096);
    let last=batch(json!([next]))["result"]["items"][0].clone();assert_eq!(last["bytes_read"],1);assert_eq!(last["eof"],true);
}
#[test]
fn batch_complete_validation_and_bounds_precede_reads() {
    let (_dir,args,content)=fixture();std::fs::write(content.join("text"),"unchanged").unwrap();
    for items in [json!([]),json!(vec![args.clone();17]),json!({"not":"array"})] {assert_eq!(batch(items)["outcome"],"rejected");}
    assert_eq!(batch(json!(vec![args.clone();16]))["result"]["items"].as_array().unwrap().len(),16);
    for (field,value) in [("relative_path",json!("../outside")),("relative_path",json!({"base64":"Li4vYQ=="})),("max_bytes",json!(0)),("max_bytes",json!(4097)),("offset",json!(i64::MAX as u64+1)),("artifact_id",json!("bad")),("store_root",json!("relative"))] {
        let mut bad=args.clone();bad[field]=value;
        let rejected=batch(json!([args,bad]));assert_eq!(rejected["outcome"],"rejected");assert!(rejected.get("result").is_none());
    }
    assert_eq!(std::fs::read_to_string(content.join("text")).unwrap(),"unchanged");
}
#[test]
fn cancelled_batch_is_an_operation_failure_not_empty_success() {
    use mrc_artifact::protocol::{Invocation,InvocationOperation,Status,execute_many};
    let (_dir,args,_)=fixture();
    let r=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"artifact_retrieve_many","input":{"items":[args]},"config":{}});
    let InvocationOperation::RetrievalMany(items)=Invocation::parse(&serde_json::to_vec(&r).unwrap()).unwrap().operation else {panic!()};
    let outcome=execute_many(items,&std::sync::atomic::AtomicBool::new(true));
    assert_eq!(outcome.status,Status::Cancelled);let r=outcome.result.unwrap();
    assert_eq!(r["complete"],false);assert_eq!(r["requested_items"],1);assert_eq!(r["items"],json!([]));
}
