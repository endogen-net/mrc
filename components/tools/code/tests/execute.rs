//! Integration via the public executable, without importing Execute implementation.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};
fn invoke(binary: &str, request: Value) -> Value {
    let mut c = Command::new(binary)
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(c.stdin.take().unwrap(), "{request}").unwrap();
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}
#[test]
#[ignore = "requires MRC_CODE_TEST_EXECUTE pointing to a freshly built Execute"]
fn discovers_routes_and_injects_working_directory() {
    let execute = std::env::var("MRC_CODE_TEST_EXECUTE").unwrap();
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("lib.rs"), "pub fn example() {}\n").unwrap();
    let tool = fs::canonicalize(env!("CARGO_BIN_EXE_mrc-tool-code")).unwrap();
    let req = |op: &str, input: Value| {
        json!({"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000",
        "operation":op,"input":input,"config":{"paths":[tool],"workdir":d.path()}})
    };
    let discovery = invoke(&execute, req("describe", json!({})));
    assert_eq!(
        discovery["result"]["discovery"]["descriptions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let calls = json!({"calls":[
        {"id":"outline","name":"code_outline","arguments":{"path":"lib.rs"}},
        {"id":"read","name":"code_read_item","arguments":{"path":"lib.rs","selector":{"by":"name","name":"example"}}},
        {"id":"find","name":"code_find_declarations","arguments":{"paths":["."],"name":"example"}},
        {"id":"bad","name":"code_outline","arguments":{"path":"lib.rs","depth":0}}
    ]});
    let r = invoke(&execute, req("execute", calls));
    let results = r["result"]["batch"]["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    for result in results {
        assert_eq!(result["status"], "completed", "{result}");
    }
    for result in &results[..3] {
        assert_eq!(
            result["response"]["result"]["files"][0]["declarations"][0]["name"],
            "example"
        );
    }
    assert_eq!(
        results[1]["response"]["result"]["files"][0]["source"],
        "pub fn example() {}"
    );
    assert_eq!(results[3]["response"]["result"]["is_error"], true);
}
