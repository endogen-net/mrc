use protocol as error_test_wire;
#[path="../../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::{Command, Stdio}};
use protocol::interfaces::tool_git as wire;
const BIN: &str = env!("CARGO_BIN_EXE_mrc-tool-git");
fn git(root: &Path, args: &[&str]) {
    let out = Command::new("/usr/bin/git").current_dir(root).args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test").env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test").env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}
fn request(root: &Path, name: &str, input: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "request_id":"git-test","operation":name,"input":input,
        "config":if name=="describe_tools" {json!({})} else {json!({"cwd":root})}})
}
fn invoke(req: Value) -> (i32, Value, Vec<u8>) {
    let name = req["operation"].as_str().unwrap();
    let mut child = Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{req}").unwrap();
    let out = child.wait_with_output().unwrap();
    let product: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}",String::from_utf8_lossy(&out.stderr)));
    let validator = jsonschema::validator_for(&wire::response_schema(name)).unwrap();
    assert!(validator.is_valid(&product), "{product}: {:?}",validator.iter_errors(&product).map(|e|e.to_string()).collect::<Vec<_>>());
    assert_eq!(product["request_id"], "git-test");
    (out.status.code().unwrap(), product["result"].clone(), out.stderr)
}
fn call(root: &Path, name: &str, input: Value) -> Value {
    let req=request(root,name,input);
    assert!(jsonschema::validator_for(&wire::request_schema(name)).unwrap().is_valid(&req),"{req}");
    let (exit,result,stderr)=invoke(req); assert_eq!(exit,0,"{result} {}",String::from_utf8_lossy(&stderr));
    assert!(!result["is_error"].as_bool().unwrap_or(false), "{result}"); result
}
#[test]
fn discover_and_observe_real_status_diff_log_without_changing_index() {
    let d=tempfile::tempdir().unwrap(); let p=d.path();
    assert_eq!(call(p,"describe_tools",json!({}))["tools"].as_array().unwrap().len(),3);
    git(p,&["init","-q"]); fs::write(p.join("one"),"original\n").unwrap();
    git(p,&["add","one"]); git(p,&["commit","-qm","first"]);
    fs::write(p.join("one"),"changed \n").unwrap();
    fs::write(p.join("new\nfile"),"new\n").unwrap();
    let index=fs::read(p.join(".git/index")).unwrap();
    let status=call(p,"git_status",json!({}));
    let entries=status["data"]["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e|e["path"]=="one"&&e["worktree"]=="M"));
    assert!(entries.iter().any(|e|e["path"]=="new\nfile"&&e["index"]=="?"));
    let patch=call(p,"git_diff",json!({})); assert!(patch["data"]["content"].as_str().unwrap().contains("+changed "));
    let summary=call(p,"git_diff",json!({"mode":"summary"}));
    assert_eq!(summary["data"]["entries"][0]["added"],1);
    let check=call(p,"git_diff",json!({"mode":"whitespace_check"}));
    assert_eq!(check["exit_code"],2); assert_eq!(check["data"]["findings"],true);
    let log=call(p,"git_log",json!({"limit":1})); assert_eq!(log["data"]["commits"][0]["subject"],"first");
    assert_eq!(fs::read(p.join(".git/index")).unwrap(),index);
    assert!(!p.join(".git/index.lock").exists());
}
#[test]
fn staged_revision_filters_renames_binary_and_pagination() {
    let d=tempfile::tempdir().unwrap(); let p=d.path(); git(p,&["init","-q"]);
    fs::write(p.join("one"),"a\n").unwrap(); git(p,&["add","one"]); git(p,&["commit","-qm","first"]);
    git(p,&["mv","one","two"]); fs::write(p.join("binary"),[0,1,2]).unwrap(); git(p,&["add","binary"]);
    let status=call(p,"git_status",json!({}));
    assert!(status["data"]["entries"].as_array().unwrap().iter().any(|e| e["path"]=="two"&&e["original_path"]=="one"));
    let summary=call(p,"git_diff",json!({"scope":"staged","mode":"summary"}));
    assert!(summary["data"]["entries"].as_array().unwrap().iter().any(|e|e["binary"]==true&&e["added"].is_null()));
    git(p,&["commit","-qm","second"]);
    let log=call(p,"git_log",json!({"limit":1})); assert_eq!(log["data"]["has_more"],true);
    let diff=call(p,"git_diff",json!({"scope":"revisions","base":"HEAD~1","head":"HEAD","mode":"summary"}));
    assert_eq!(diff["data"]["entries"].as_array().unwrap().len(),3);
}
#[test]
fn paths_are_literal_and_non_utf8_names_are_preserved() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let d=tempfile::tempdir().unwrap(); let p=d.path(); git(p,&["init","-q"]);
    fs::write(p.join("[one]"),"x").unwrap(); fs::write(p.join("o"),"x").unwrap();
    let filtered=call(p,"git_status",json!({"paths":["[one]"]}));
    assert_eq!(filtered["data"]["entries"].as_array().unwrap().len(),1);
    fs::write(p.join(OsString::from_vec(vec![b'x',0xff])),"x").unwrap();
    let status=call(p,"git_status",json!({}));
    assert!(status["data"]["entries"].as_array().unwrap().iter().any(|e|e["path"]["base64"].is_string()));
    assert_eq!(call(p,"git_status",json!({"limit":1}))["data"]["truncated"],true);
}
#[test]
fn unsafe_arguments_and_git_rejections_remain_distinct_from_tool_failures() {
    let d=tempfile::tempdir().unwrap(); let p=d.path();
    for input in [json!({"scope":"revisions"}),json!({"scope":"revisions","base":"--output=bad"}),json!({"base":"HEAD"})] {
        let (exit,r,err)=invoke(request(p,"git_diff",input)); assert_eq!(exit,0); assert!(err.is_empty());
        assert_eq!(r["error"]["code"],"invalid_request");
    }
    let (exit,r,err)=invoke(request(p,"git_status",json!({}))); assert_eq!(exit,0); assert!(!err.is_empty());
    let reports=error_test::headers(&err);assert!(reports.iter().all(|r|r["disposition"]=="observation"));
    assert_eq!(r["error"]["code"],"dependency_session_failed"); assert!(r["stderr"].as_str().unwrap().contains("git repository"));
    let mut req=request(p,"git_status",json!({})); req["config"]["git_binary"]=json!("/missing/git");
    let (exit,r,err)=invoke(req); assert_eq!(exit,1); assert_eq!(r["result_complete"],false);
    assert!(!err.is_empty());
}
#[test]
fn executable_configuration_cannot_enable_external_diff_or_fsmonitor() {
    let d=tempfile::tempdir().unwrap(); let p=d.path(); git(p,&["init","-q"]);
    fs::write(p.join("one"),"a\n").unwrap(); git(p,&["add","one"]); git(p,&["commit","-qm","first"]);
    fs::write(p.join("one"),"b\n").unwrap();
    let command=format!("touch {}",p.join("external-ran").display());
    git(p,&["config","diff.external",&command]); git(p,&["config","core.fsmonitor",&command]);
    call(p,"git_status",json!({})); call(p,"git_diff",json!({})); call(p,"git_log",json!({}));
    assert!(!p.join("external-ran").exists());
}
#[test]
fn bounded_git_output_and_timeout_settle_without_a_false_complete_result() {
    use std::os::unix::fs::PermissionsExt;
    let d=tempfile::tempdir().unwrap(); let p=d.path();
    let fake=p.join("fake-git"); fs::write(&fake,"#!/bin/sh\nexec /usr/bin/yes x\n").unwrap();
    fs::set_permissions(&fake,fs::Permissions::from_mode(0o700)).unwrap();
    let mut req=request(p,"git_status",json!({})); req["config"]["git_binary"]=json!(fake);
    let (exit,r,err)=invoke(req); assert_eq!(exit,1); assert_eq!(r["result_complete"],false);
    assert!(String::from_utf8_lossy(&err).contains("output_limit"));
    fs::write(&fake,"#!/bin/sh\nexec /bin/sleep 10\n").unwrap();
    let mut req=request(p,"git_status",json!({})); req["config"]["git_binary"]=json!(fake); req["config"]["timeout_seconds"]=json!(1);
    let (exit,r,err)=invoke(req); assert_eq!(exit,1); assert_eq!(r["result_complete"],false);
    assert!(String::from_utf8_lossy(&err).contains("dependency_timeout"));
}

#[test]
fn partial_clones_are_rejected_without_fetching() {
    let d=tempfile::tempdir().unwrap(); let p=d.path(); git(p,&["init","-q"]);
    git(p,&["config","remote.origin.promisor","true"]);
    let (exit,r,err)=invoke(request(p,"git_log",json!({})));
    assert_eq!(exit,0); assert!(err.is_empty());
    assert_eq!(r["error"]["code"],"invalid_request");
    assert!(r["error"]["message"].as_str().unwrap().contains("implicit object fetching"));
}

#[test]
fn discovery_and_configuration_schemas_are_self_contained() {
    let out=Command::new(BIN).args(["describe","--json"]).output().unwrap(); assert!(out.status.success());
    let discovery:Value=serde_json::from_slice(&out.stdout).unwrap();
    assert!(jsonschema::validator_for(&protocol::schemas::discovery()).unwrap().is_valid(&discovery));
    for contract in discovery["contracts"].as_array().unwrap() {
        let cfg=if contract["id"].as_str().unwrap().ends_with("/describe_tools") {json!({})} else {json!({"cwd":"/tmp"})};
        assert!(jsonschema::validator_for(&contract["configuration"]).unwrap().is_valid(&cfg));
    }
}
#[test]
fn signal_cancels_the_owned_git_process() {
    use std::{os::unix::fs::PermissionsExt,time::{Duration,Instant}};
    let d=tempfile::tempdir().unwrap(); let p=d.path(); let fake=p.join("fake-git");
    fs::write(&fake,format!("#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 20\n",p.join("pid").display())).unwrap();
    fs::set_permissions(&fake,fs::Permissions::from_mode(0o700)).unwrap();
    let mut req=request(p,"git_status",json!({})); req["config"]["git_binary"]=json!(fake);
    let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{req}").unwrap();
    let deadline=Instant::now()+Duration::from_secs(5);
    while !p.join("pid").exists() {assert!(Instant::now()<deadline); std::thread::sleep(Duration::from_millis(10));}
    let pid:i32=fs::read_to_string(p.join("pid")).unwrap().trim().parse().unwrap();
    assert_eq!(unsafe {libc::kill(child.id() as i32,libc::SIGTERM)},0);
    let out=child.wait_with_output().unwrap(); assert_eq!(out.status.code(),Some(1));
    let result:Value=serde_json::from_slice(&out.stdout).unwrap(); assert_eq!(result["result"]["result_complete"],false);
    assert!(String::from_utf8_lossy(&out.stderr).contains("cancelled"));
    assert_eq!(unsafe {libc::kill(pid,0)},-1);
}

#[test]
fn explicit_cwd_overrides_the_starting_directory_without_fallback() {
    let d=tempfile::tempdir().unwrap(); let p=d.path(); let repo=p.join("repo"); fs::create_dir(&repo).unwrap();
    git(&repo,&["init","-q"]); fs::write(repo.join("one"),"one").unwrap();
    let result=call(p,"git_status",json!({"cwd":repo})); assert_eq!(result["data"]["entries"][0]["path"],"one");
    let (exit,r,err)=invoke(request(&repo,"git_status",json!({"cwd":p.join("missing")})));
    assert_eq!(exit,1); assert_eq!(r["result_complete"],false); assert!(!err.is_empty());
    let (exit,r,err)=invoke(request(&repo,"git_status",json!({"cwd":"relative"})));
    assert_eq!(exit,0); assert_eq!(r["error"]["code"],"invalid_request"); assert!(err.is_empty());
}
