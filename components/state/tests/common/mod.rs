use mrc_discovery_protocol as error_test_wire;
#[path="../../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value, json};
use std::{io::Write, process::{Command, Stdio}};
use tempfile::TempDir;
pub fn invoke(db: &std::path::Path, operations: Vec<Value>) -> Vec<Value> {
    operations.into_iter().map(|mut op| {
        let fields = op.as_object_mut().unwrap();
        let operation = fields.remove("op").unwrap();
        let observation = fields.remove("observation");
        let error_socket = fields.remove("error_socket");
        let mut request = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":operation,"input":op,"config":{"database_path":db}});
        if let Some(v) = observation { request["observation"] = v; }
        if let Some(v) = error_socket { request["error_socket"] = v; }
        let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-state")).arg("invoke")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || { writeln!(stdin, "{request}").unwrap(); });
        let output = child.wait_with_output().unwrap(); writer.join().unwrap();
        if output.status.success() {
            assert!(output.stderr.is_empty()); serde_json::from_slice(&output.stdout).unwrap()
        } else {
            assert!(output.stdout.is_empty()); assert!([Some(1),Some(2)].contains(&output.status.code()));
            error_test::terminal(&output.stderr).unwrap()
        }
    }).collect()
}
pub fn database() -> (TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap(); let db = directory.path().join("state.sqlite");
    assert_eq!(invoke(&db, vec![json!({"op":"database_init"})])[0]["protocol"], "mrc-component");
    (directory, db)
}

#[allow(dead_code)]
pub fn runtime()->Value {json!({"auth_endpoint":{"command":"/auth","args":["invoke"]},"account":"a","run_endpoint":{"command":"/run","args":["invoke"]},"context":null,"launch_cwd":null,"execution":{"settings":{"model":"m","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},"turn_endpoint":{"command":"/turn","args":["invoke"]},"execute_endpoint":{"command":"/execute","args":["invoke"]},"max_turns":2,"max_tool_calls":2,"request_timeout_seconds":30,"tool_timeout_seconds":30}})}
