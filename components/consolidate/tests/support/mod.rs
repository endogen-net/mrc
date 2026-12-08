use protocol as error_test_wire;
#[path="../../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use std::{io::Write, path::PathBuf, process::{Command, Stdio}, time::{SystemTime, UNIX_EPOCH}};
use serde_json::{Value, json};

pub const CONSOLIDATE: &str = env!("CARGO_BIN_EXE_mrc-consolidate");
pub struct Directory(pub PathBuf);
impl Directory {
    pub fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!("mrc-context-sources-{}-{}-{}", std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir(&path).unwrap(); Self(path)
    }
    pub fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.join(name); std::fs::write(&path, body).unwrap(); path
    }
}
impl Drop for Directory {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}
pub fn machine(command: &str, args: &[String], request: &Value) -> Value {
    let mut child = Command::new(command).args(args).stdin(Stdio::piped()).stdout(Stdio::piped())
        .stderr(Stdio::piped()).spawn().unwrap();
    let mut bytes = serde_json::to_vec(request).unwrap(); bytes.push(b'\n');
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    if !output.status.success() {
        assert!([Some(1),Some(2),Some(3)].contains(&output.status.code()));
        let record:Value=error_test::terminal(&output.stderr).expect("structured required failure");
        assert_eq!(record["protocol"],"mrc-message"); return record;
    }
    assert!(output.stderr.is_empty(), "test executable stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout.last(), Some(&b'\n'));
    serde_json::from_slice(&output.stdout).unwrap()
}
pub fn source(command: &str, args: Vec<String>, database: &std::path::Path) -> Value {
    json!({"endpoint":{"command":command,"args":args}, "config":{"database_path":database}})
}
pub fn request(source: &Value) -> Value {
    json!({"trace_id":"11111111-1111-4111-8111-111111111111","protocol":"mrc-component","version":1,"operation":"build","request_id":"r",
        "input":{"scope_id":"scope","prompt":"current","policies":[]},
        "config":{"state":source,"understanding":source,"policy":source,
            "replay_format":"openai_responses_v1","history_projection":"execution_replay_v1","budget_bytes":1048576}})
}
pub fn context(request:&Value)->Value {machine(&std::env::var("MRC_CONTEXT_TEST_CONTEXT").expect("select Context"), &["invoke".into()],request)}
pub fn consolidate(request:&Value)->Value {machine(CONSOLIDATE,&["invoke".into()],request)}
