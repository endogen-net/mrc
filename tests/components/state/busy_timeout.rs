mod common;
use serde_json::{Value, json};
use std::{io::Write, process::{Command, Stdio}, time::{Duration, Instant}};

fn request(db: &std::path::Path, timeout: Option<u32>) -> Value {
    let mut request = json!({"protocol":"mrc-component","version":1,
        "trace_id":"12345678-1234-4234-8234-123456789abc",
        "operation":"database_init","input":{},"config":{"database_path":db}});
    if let Some(timeout) = timeout { request["config"]["busy_timeout_ms"] = json!(timeout); }
    request
}
fn start(request: Value) -> std::process::Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-state")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    child
}

#[test]
fn default_waits_for_a_competing_writer_beyond_old_timeout() {
    let (_dir, db) = common::database();
    let lock = rusqlite::Connection::open(&db).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut child = start(request(&db, None));
    std::thread::sleep(Duration::from_millis(800));
    assert!(child.try_wait().unwrap().is_none(), "writer should still be waiting");
    lock.execute_batch("COMMIT").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn configured_wait_expires_without_releasing_other_writers_lock() {
    let (_dir, db) = common::database();
    let lock = rusqlite::Connection::open(&db).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let begin = Instant::now();
    let out = start(request(&db, Some(100))).wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(begin.elapsed() >= Duration::from_millis(90));
    assert!(begin.elapsed() < Duration::from_secs(5));
    let report: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(report["code"], "database_error");
    assert_eq!(report["facts"]["sqlite_code"], "DatabaseBusy");
    lock.execute_batch("ROLLBACK").unwrap();
}
