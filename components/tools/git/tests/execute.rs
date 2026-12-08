//! Composition through the public Execute executable, not its implementation.
use serde_json::{Value, json};
use std::{fs, io::Write, process::{Command, Stdio}};
fn invoke(binary: &str, request: Value) -> Value {
    let mut child=Command::new(binary).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();
    let out=child.wait_with_output().unwrap();
    assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
#[ignore="requires explicit MRC_GIT_TEST_EXECUTE pointing to a freshly built Execute"]
fn execute_discovers_routes_and_injects_the_working_directory() {
    let execute=std::env::var("MRC_GIT_TEST_EXECUTE").unwrap();
    let d=tempfile::tempdir().unwrap(); let p=d.path();
    let git=|args: &[&str]| assert!(Command::new("/usr/bin/git").args(args).current_dir(p)
        .env("GIT_CONFIG_GLOBAL","/dev/null").env("GIT_AUTHOR_NAME","Test").env("GIT_AUTHOR_EMAIL","test@example.invalid")
        .env("GIT_COMMITTER_NAME","Test").env("GIT_COMMITTER_EMAIL","test@example.invalid").status().unwrap().success());
    git(&["init","-q"]); fs::write(p.join("one"),"one\n").unwrap(); git(&["add","one"]); git(&["commit","-qm","first"]);
    fs::write(p.join("one"),"two\n").unwrap();
    let tool=fs::canonicalize(env!("CARGO_BIN_EXE_mrc-tool-git")).unwrap();
    let config=json!({"paths":[tool],"workdir":p});
    let request=|name: &str, input: Value| json!({"protocol":"mrc-component","version":1,
        "trace_id":"00000000-0000-0000-0000-000000000001","operation":name,"input":input,"config":config});
    let discovery=invoke(&execute,request("describe",json!({})));
    assert_eq!(discovery["result"]["discovery"]["descriptions"].as_array().unwrap().len(),3);
    let result=invoke(&execute,request("execute",json!({"calls":[
        {"id":"bad","name":"git_diff","arguments":{"scope":"revisions"}},
        {"id":"status","name":"git_status","arguments":{}},
        {"id":"diff","name":"git_diff","arguments":{"mode":"summary"}},
        {"id":"log","name":"git_log","arguments":{"limit":1}}
    ]})));
    let results=result["result"]["batch"]["results"].as_array().unwrap();
    assert_eq!(results.len(),4);
    for r in results {assert_eq!(r["status"],"completed","{r}");}
    assert_eq!(results[0]["response"]["result"]["is_error"],true);
    assert_eq!(results[1]["response"]["result"]["data"]["entries"][0]["path"],"one");
    assert_eq!(results[2]["response"]["result"]["data"]["entries"][0]["added"],1);
    assert_eq!(results[3]["response"]["result"]["data"]["commits"][0]["subject"],"first");
}
