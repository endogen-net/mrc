use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Stdio}};
pub fn invoke(db:&std::path::Path,op:&str,input:Value)->Value {
    let request=json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":op,"input":input,"config":{"database_path":db}});
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-understanding")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();
    let output=child.wait_with_output().unwrap();
    if output.status.success() {
        assert!(output.stderr.is_empty()); serde_json::from_slice(&output.stdout).unwrap()
    } else {
        assert!(output.stdout.is_empty()); assert!([Some(1),Some(2)].contains(&output.status.code()));
        error_test::terminal(&output.stderr).unwrap()
    }
}
pub fn database()->(tempfile::TempDir,std::path::PathBuf) {
    let dir=tempfile::tempdir().unwrap();let db=dir.path().join("records.sqlite");
    assert_eq!(invoke(&db,"database_init",json!({}))["protocol"],"mrc-component");
    (dir,db)
}
