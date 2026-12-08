use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value, json};
use std::{io::{Read, Write}, os::unix::net::UnixListener, process::{Command, Stdio}, time::{Duration, Instant}};
const BIN: &str = env!("CARGO_BIN_EXE_mrc-understanding");
fn envelope(path: &std::path::Path) -> Value { json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"database_init","input":{},"config":{"database_path":path},"request_id":"correlation"}) }
fn raw(args: &[&str], bytes: &[u8]) -> std::process::Output {
    let mut child=Command::new(BIN).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut pipe=child.stdin.take().unwrap(); let bytes=bytes.to_vec();
    let writer=std::thread::spawn(move || { let _=pipe.write_all(&bytes); });
    let out=child.wait_with_output().unwrap(); writer.join().unwrap(); out
}
fn send(request: &Value) -> std::process::Output { raw(&["invoke"], format!("{request}\n").as_bytes()) }
fn error(out: &std::process::Output, exit: i32) -> Value {
    assert_eq!(out.status.code(),Some(exit),"{}",String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty());
    let typed: mrc_discovery_protocol::report::Report = mrc_discovery_protocol::codec::decode(&out.stderr, 8192).unwrap();
    let m=serde_json::to_value(typed).unwrap();
    assert_eq!(m["protocol"],"mrc-message"); assert_eq!(m["level"],"error");
    assert_eq!(m["component"],"mrc-understanding"); m
}
#[test]
fn discovery_is_static_and_single_request_is_authoritative() {
    let dir=tempfile::tempdir().unwrap();
    let out=Command::new(BIN).args(["describe","--json"]).current_dir(dir.path()).output().unwrap();
    assert!(out.status.success()); assert!(out.stderr.is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(),0);
    let d:Value=serde_json::from_slice(&out.stdout).unwrap();
    for c in d["contracts"].as_array().unwrap() {
        assert_eq!(c["invocation"],json!(["invoke"])); assert_eq!(c["execution"]["requests_per_process"],1);
        assert_eq!(c["execution"]["exits"],json!({"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3}));
        assert!(!c.to_string().contains("--stream"));
    }
    for args in [vec!["invoke","--stream"],vec!["bad"],vec!["invoke","--store","/x"]] { error(&raw(&args,b""),2); }
    assert!(raw(&["--help"],b"").status.success()); assert!(raw(&["--version"],b"").status.success());
}
#[test]
fn framing_rejection_and_correlation_have_no_effects() {
    let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("uncreated"); let request=envelope(&path);
    for bytes in [vec![],b"{}".to_vec(),b"not json\n".to_vec(),format!("{request}").into_bytes()] {
        assert_eq!(error(&raw(&["invoke"],&bytes),2)["outcome"],"rejected"); assert!(!path.exists());
    }
    let mut invalid=request.clone(); invalid["extra"]=json!("SECRET_SENTINEL");
    let out=send(&invalid); assert!(error(&out,2).get("request_id").is_none());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_SENTINEL"));
    invalid["request_id"]=json!("x".repeat(257)); assert!(error(&send(&invalid),2).get("request_id").is_none());
    // Ambiguous correlation is not accepted or echoed.
    let duplicate=format!("{{\"request_id\":\"one\",\"request_id\":\"two\"}}\n");
    assert!(error(&raw(&["invoke"],duplicate.as_bytes()),2).get("request_id").is_none());
}
#[test]
fn both_socket_fields_validate_before_storage_and_never_inherit() {
    let dir=tempfile::tempdir().unwrap();
    for field in ["observation","error_socket"] {
        for value in [json!(null),json!({"socket_path":"relative"}),json!({"socket_path":"/a\u{0}b"}),
            json!({"socket_path":format!("/{}","x".repeat(200))}),json!({"socket_path":"/x","extra":true})] {
            let path=dir.path().join("uncreated"); let mut request=envelope(&path); request[field]=value;
            error(&send(&request),2); assert!(!path.exists());
        }
    }
    let mut request=envelope(&dir.path().join("available"));
    select_output(&mut request,"observation",&(dir.path().join("no-observer")),&["diagnostic"]);
    select_output(&mut request,"error_socket",&(dir.path().join("no-errors")),&["error","warning"]);
    let out=send(&request); assert!(out.status.success()); assert!(out.stderr.is_empty());
    let product:Value=serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(product["protocol"],"mrc-component"); assert_eq!(product["request_id"],"correlation");
    assert!(product.get("status").is_none()); assert!(product.get("error").is_none());
}
#[test]
fn one_newline_starts_work_without_eof_and_second_request_has_no_effect() {
    let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("first"); let second=dir.path().join("never");
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut input=child.stdin.take().unwrap();
    writeln!(input,"{}\n{}",envelope(&path),envelope(&second)).unwrap();
    // Keep input open. The child must finish on its first newline.
    let deadline=Instant::now()+Duration::from_secs(2);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now()<deadline,"entry waited for EOF"); std::thread::sleep(Duration::from_millis(10));
    }
    drop(input); let out=child.wait_with_output().unwrap(); assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(),1); assert!(path.exists()); assert!(!second.exists());
}
#[test]
fn deliberate_safe_errors_are_direct_socket_copies_and_observations_are_separate() {
    let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("SECRET_PATH");
    std::fs::write(&path,b"SECRET_CONTENT").unwrap();
    let obs_path=dir.path().join("observe"); let err_path=dir.path().join("errors");
    let obs=UnixListener::bind(&obs_path).unwrap(); let errs=UnixListener::bind(&err_path).unwrap();
    let mut request=envelope(&path);
    select_output(&mut request,"observation",&(obs_path),&["diagnostic"]); select_output(&mut request,"error_socket",&(err_path),&["error","warning"]);
    let out=send(&request); let m=error(&out,1); assert_eq!(m["request_id"],"correlation");
    let (mut stream,_)=errs.accept().unwrap(); stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut copies=Vec::new(); stream.read_to_end(&mut copies).unwrap(); error_test::assert_projections(&socket_payloads(&copies),&out.stderr);
    let (mut stream,_)=obs.accept().unwrap(); stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut observations=String::new(); stream.read_to_string(&mut observations).unwrap();
    let messages:Vec<Value>=observations.lines().map(|l|serde_json::from_str(l).unwrap()).collect();
    assert_eq!(messages.len(),2); assert_eq!(messages[0]["kind"],"diagnostic");
    assert_eq!(messages[0]["instance_id"],m["instance_id"]);
    assert!(!observations.contains("SECRET")); assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
    // A collector alone is valid; its absence never downgrades required failure.
    request["output_targets"].as_array_mut().unwrap().retain(|t|t["id"]!="observation");
    select_output(&mut request,"error_socket",&(dir.path().join("missing")),&["error","warning"]); error(&send(&request),1);
}
#[test]
fn required_delivery_failure_does_not_undo_completed_storage() {
    let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("persisted");
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take()); writeln!(child.stdin.take().unwrap(),"{}",envelope(&path)).unwrap();
    let out=child.wait_with_output().unwrap(); let m=error(&out,3); assert_eq!(m["outcome"],"delivery_failed"); assert!(path.exists());
    let full=std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(full).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"not json").unwrap(); assert_eq!(child.wait_with_output().unwrap().status.code(),Some(3));
}
#[test]
fn idle_cancellation_is_a_failed_product_not_successful_eof() {
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(50)); unsafe { libc::kill(child.id() as i32,libc::SIGTERM); }
    let deadline=Instant::now()+Duration::from_secs(2);
    while child.try_wait().unwrap().is_none() { assert!(Instant::now()<deadline); std::thread::sleep(Duration::from_millis(10)); }
    assert_eq!(error(&child.wait_with_output().unwrap(),1)["outcome"],"cancelled");
}

#[test]
fn lost_publication_delivery_preserves_committed_identity_without_content() {
    let dir=tempfile::tempdir().unwrap(); let path=dir.path().join("records");
    assert!(send(&envelope(&path)).status.success());
    let mut request=envelope(&path);
    request["operation"]=json!("publish");
    request["input"]=json!({"scope_id":"scope","understanding_type":"consolidation","expected_revision":0,
        "content":"SECRET_CONSOLIDATION","coverage":{"through_ordinal":0,"through_interaction_id":null}});
    let err_path=dir.path().join("errors"); let errs=UnixListener::bind(&err_path).unwrap();
    select_output(&mut request,"error_socket",&(err_path),&["error","warning"]);
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take()); writeln!(child.stdin.take().unwrap(),"{request}").unwrap();
    let out=child.wait_with_output().unwrap(); let m=error(&out,3);
    assert_eq!(m["outcome"],"delivery_failed"); assert!(m.get("settlement").is_none());
    assert_eq!(m["details"]["transaction"],"committed");
    assert_eq!(m["details"]["publication"]["revision"],1);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_CONSOLIDATION"));
    let (mut stream,_)=errs.accept().unwrap(); stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut copies=Vec::new(); stream.read_to_end(&mut copies).unwrap(); error_test::assert_projections(&socket_payloads(&copies),&out.stderr);
    request.as_object_mut().unwrap().remove("error_socket");
    request["operation"]=json!("current"); request["input"]=json!({"scope_id":"scope","understanding_type":"consolidation"});
    let out=send(&request); assert!(out.status.success());
    let current:Value=serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(current["result"]["understanding"]["id"],m["details"]["publication"]["understanding_id"]);
    assert_eq!(current["result"]["understanding"]["revision"],1);
}

#[test]
fn discovery_omits_instance_database_and_has_no_storage_effects() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    for xdg in [None, Some(data.as_os_str()), Some(std::ffi::OsStr::new("relative"))] {
        let mut command = Command::new(BIN);
        command.args(["describe", "--json"]).env("HOME", &home).env_remove("XDG_DATA_HOME");
        if let Some(xdg) = xdg { command.env("XDG_DATA_HOME", xdg); }
        let out = command.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let discovery: Value = serde_json::from_slice(&out.stdout).unwrap();
        let field = &discovery["contracts"][0]["configuration"]["properties"]["database_path"];
        assert!(field.get("default").is_none());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    let out = Command::new(BIN).args(["describe", "--json"])
        .env_remove("HOME").env_remove("XDG_DATA_HOME").output().unwrap();
    assert!(out.status.success());
    let discovery: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(discovery["contracts"][0]["configuration"]["properties"]["database_path"].get("default").is_none());
}

#[test]
fn create_only_initialization_refuses_existing_entries_and_missing_parent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fresh.sqlite");
    let mut request = envelope(&path); request["input"] = json!({"create_only":true});
    assert!(send(&request).status.success());
    let discovery: Value = serde_json::from_slice(&Command::new(BIN).args(["describe", "--json"]).output().unwrap().stdout).unwrap();
    let contract = discovery["contracts"][0]["request"]["oneOf"].as_array().unwrap().iter().find(|c| c["properties"]["operation"]["const"] == "database_init").unwrap();
    let input = &contract["properties"]["input"];
    assert_eq!(input["properties"]["create_only"]["type"], "boolean");
    assert_eq!(input["properties"]["create_only"]["default"], false);
    let before = std::fs::read(&path).unwrap();
    assert_eq!(error(&send(&request), 1)["code"], "file_exists");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    // Existing repeat-safe initialization remains available to other callers.
    assert!(send(&envelope(&path)).status.success());
    let foreign = dir.path().join("foreign"); std::fs::write(&foreign, b"keep me").unwrap();
    request["config"]["database_path"] = json!(foreign);
    assert_eq!(error(&send(&request), 1)["code"], "file_exists");
    assert_eq!(std::fs::read(&foreign).unwrap(), b"keep me");
    let link = dir.path().join("dangling");
    std::os::unix::fs::symlink(dir.path().join("absent"), &link).unwrap();
    request["config"]["database_path"] = json!(link);
    assert_eq!(error(&send(&request), 1)["code"], "file_exists");
    assert!(!dir.path().join("absent").exists());
    request["config"]["database_path"] = json!(dir.path().join("missing/state.sqlite"));
    assert_eq!(error(&send(&request), 1)["code"], "database_error");
    assert!(!dir.path().join("missing").exists());
    request["input"] = json!({"create_only":"true"});
    error(&send(&request), 2);
}

#[test]
fn concurrent_create_only_initialization_has_one_winner() {
    let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("race.sqlite");
    let mut request = envelope(&path); request["input"] = json!({"create_only":true});
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = (0..2).map(|_| {
        let request = request.clone(); let barrier = barrier.clone();
        std::thread::spawn(move || { barrier.wait(); send(&request) })
    }).collect();
    let outputs: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(outputs.iter().filter(|o| o.status.success()).count(), 1);
    assert_eq!(error(outputs.iter().find(|o| !o.status.success()).unwrap(), 1)["code"], "file_exists");
    assert!(send(&envelope(&path)).status.success());
}


#[test]
fn init_cli_creates_once_and_uses_the_protocol_product() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cli.sqlite");
    let init = || Command::new(BIN).args(["init", "--database-path", "cli.sqlite"])
        .current_dir(dir.path()).stdin(Stdio::null()).output().unwrap();
    let out = init();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stderr.is_empty());
    let product: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(product["protocol"], "mrc-component");
    assert_eq!(product["version"], 1);
    uuid::Uuid::parse_str(product["trace_id"].as_str().unwrap()).unwrap();
    assert!(path.is_file());
    let before = std::fs::read(&path).unwrap();
    assert_eq!(error(&init(), 1)["code"], "file_exists");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(send(&envelope(&path)).status.success());
    let absolute = dir.path().join("absolute.sqlite");
    let out = Command::new(BIN).args(["init", "--database-path"]).arg(&absolute)
        .stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(absolute.is_file());
}

#[test]
fn init_cli_rejects_bad_arguments_and_preserves_existing_entries() {
    for args in [vec!["init", "--database-path"],
        vec!["init", "--database-path", ""], vec!["init", "--path", "/unused"],
        vec!["init", "--database-path", "/unused", "--force"]] {
        error(&raw(&args, b""), 2);
    }
    let dir = tempfile::tempdir().unwrap();
    let foreign = dir.path().join("foreign");
    std::fs::write(&foreign, b"keep me").unwrap();
    let directory = dir.path().join("directory"); std::fs::create_dir(&directory).unwrap();
    let link = dir.path().join("dangling");
    std::os::unix::fs::symlink(dir.path().join("absent"), &link).unwrap();
    for path in [&foreign, &directory, &link] {
        let out = Command::new(BIN).args(["init", "--database-path"]).arg(path).output().unwrap();
        assert_eq!(error(&out, 1)["code"], "file_exists");
    }
    assert_eq!(std::fs::read(&foreign).unwrap(), b"keep me");
    assert!(directory.is_dir()); assert!(link.is_symlink());
    assert!(!dir.path().join("absent").exists());
    let out = Command::new(BIN).args(["init", "--database-path"])
        .arg(dir.path().join("missing/db.sqlite")).output().unwrap();
    assert_eq!(error(&out, 1)["code"], "database_error");
    assert!(!dir.path().join("missing").exists());
    let help = raw(&["--help"], b"");
    assert!(String::from_utf8_lossy(&help.stdout).contains("init [--database-path PATH]"));
}

#[test]
fn init_cli_uses_entry_data_directory_and_refuses_existing_database() {
    let dir = tempfile::tempdir().unwrap();
    for xdg in [true, false] {
        let home = dir.path().join(if xdg { "xdg" } else { "home" });
        let command = |args: &[&str]| {
            let mut command = Command::new(BIN);
            command.args(args).env("HOME", &home).env_remove("XDG_CONFIG_HOME").env_remove("XDG_DATA_HOME");
            if xdg { command.env("XDG_DATA_HOME", &home); }
            command.output().unwrap()
        };
        let discovery: Value = serde_json::from_slice(&command(&["describe", "--json"]).stdout).unwrap();
        assert!(discovery["contracts"][0]["configuration"]["properties"]["database_path"].get("default").is_none());
        let cfg=home.join(".config/mrc");
        std::fs::create_dir_all(&cfg).unwrap();
        let data=home.join("retained");
        std::fs::write(cfg.join("config.yaml"),json!({"paths":{"config":cfg,"data":data,"state":home}}).to_string()).unwrap();
        let path=data.join("understanding.sqlite");
        let path=path.as_path();
        let out = command(&["init"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(std::path::Path::new(path).is_file());
        let before = std::fs::read(path).unwrap();
        assert_eq!(error(&command(&["init"]), 1)["code"], "file_exists");
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
    let out = Command::new(BIN).arg("init").env_remove("HOME").env_remove("XDG_DATA_HOME").output().unwrap();
    assert_eq!(error(&out, 2)["code"], "invalid_request");
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}

fn message_lines(bytes:&[u8])->Vec<serde_json::Value> { std::str::from_utf8(bytes).unwrap().lines().map(|line|serde_json::from_str(line).unwrap()).collect() }
fn socket_payloads(bytes:&[u8])->Vec<serde_json::Value> {message_lines(bytes).into_iter().map(|record| {assert_eq!(record["protocol"],"mrc-output");record["values"][""].clone()}).collect()}
