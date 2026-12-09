//! Real shell facts over ordinary selected output, not diagnostic inference.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixListener,
    process::{Command, Stdio},
    time::Duration,
};
const TRACE: &str = "12345678-1234-4234-8234-123456789abc";
fn run(command: &str, cwd: &str) -> Vec<Value> {
    selected(command, cwd, &[])
        .into_iter()
        .map(|values| values[""].clone())
        .collect()
}
fn selected(command: &str, cwd: &str, fields: &[&str]) -> Vec<Value> {
    selected_with_timeout(command, cwd, fields, 5)
}
fn selected_with_timeout(command: &str, cwd: &str, fields: &[&str], timeout: u64) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"call-1","operation":"exec",
        "input":{"command":command,"cwd":cwd,"timeout_seconds":timeout,"max_output_bytes":64},"config":{},
        "output_targets":[{"id":"ordinary-shell-watch","socket_path":path,"select":{"kinds":["data"],"surfaces":["shell.execution"],"fields":fields}}]});
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("{e}"),
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let records: Vec<Value> = BufReader::new(stream)
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    let result = child.wait_with_output().unwrap();
    assert!(!result.stdout.is_empty());
    for record in &records {
        assert_eq!(record["trace_id"], TRACE);
        assert_eq!(record["surface"], "shell.execution");
        assert_eq!(record["target_id"], "ordinary-shell-watch");
    }
    records
        .into_iter()
        .map(|record| record["values"].clone())
        .collect()
}
#[test]
fn launch_and_nonzero_exit_are_separate_facts() {
    let events = run("printf '**literal**\\n'; exit 7", "/tmp");
    assert_eq!(
        events
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["launch_attempted", "started", "completed"]
    );
    assert_eq!(events[0]["command"], "printf '**literal**\\n'; exit 7");
    assert_eq!(events[0]["cwd"], "/tmp");
    assert_eq!(events[0]["shell"], "/bin/sh");
    assert_eq!(events[2]["exit_code"], 7);
    assert_eq!(events[2]["process_settled"], true);
    assert!(events[2]["elapsed_ms"].as_u64().is_some());
    assert!(events[2].get("stdout").is_none());
}
#[test]
fn invalid_cwd_never_claims_a_launch() {
    let events = run("echo should-not-run", "/missing-monitor-test-directory");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "completed");
    assert_eq!(events[0]["error"], "invalid_arguments");
    assert!(events[0]["process_settled"].is_null());
    assert!(events[0]["elapsed_ms"].is_null());
}

#[test]
fn ordinary_selection_can_project_commands_without_results() {
    let values = selected(
        "printf secret-output",
        "/tmp",
        &["/event", "/request_id", "/command", "/cwd"],
    );
    assert_eq!(values.len(), 3);
    assert_eq!(values[0]["/command"], "printf secret-output");
    assert_eq!(values[0]["/cwd"], "/tmp");
    for value in &values {
        assert_eq!(value["/request_id"], "call-1");
        assert!(value.get("/stdout").is_none());
        assert!(value.get("/stderr").is_none());
        assert!(value.get("").is_none());
    }
}

#[test]
fn duration_covers_execution_and_settled_timeout() {
    let events = run("sleep 0.05", "/tmp");
    assert!(events.last().unwrap()["elapsed_ms"].as_u64().unwrap() >= 50);
    let events = selected_with_timeout("sleep 5", "/tmp", &[], 1);
    let completed = &events.last().unwrap()[""];
    assert_eq!(completed["error"], "timeout", "{events:#?}");
    assert_eq!(completed["process_settled"], true);
    assert!(completed["elapsed_ms"].as_u64().unwrap() >= 1000);
}

#[test]
fn pipe_output_arrives_before_exit_and_does_not_follow_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"live-call","operation":"exec",
        "input":{"command":"printf 'first\\n'; printf 'warning\\n' >&2; printf hidden > only-file; sleep 1; printf 'last\\n'","cwd":dir.path(),"timeout_seconds":5,"max_output_bytes":64},"config":{},
        "output_targets":[{"id":"live","socket_path":path,"select":{"kinds":["data"],"surfaces":["shell.output"]}}]});
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("{e}"),
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let first: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(first["surface"], "shell.output");
    assert_eq!(first["values"][""]["event"], "chunk");
    assert!(
        child.try_wait().unwrap().is_none(),
        "must arrive while command is active"
    );
    let mut events = vec![first["values"][""].clone()];
    for line in reader.lines() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        events.push(v["values"][""].clone());
    }
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    let data = events
        .iter()
        .filter_map(|e| e["data"].as_str())
        .collect::<String>();
    assert!(data.contains("first\n") && data.contains("last\n") && data.contains("warning\n"));
    assert!(!data.contains("hidden"));
    let response: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        response["result"]["stdout"]["excerpt"]["data"],
        "first\nlast\n"
    );
    assert_eq!(response["result"]["stderr"]["excerpt"]["data"], "warning\n");
    assert_eq!(events.iter().filter(|e| e["event"] == "end").count(), 2);
}

#[test]
fn unread_output_receiver_does_not_block_pipe_drain() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.sock");
    let _listener = UnixListener::bind(&path).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"slow-call","operation":"exec",
        "input":{"command":"head -c 2097152 /dev/zero","cwd":dir.path(),"timeout_seconds":3,"max_output_bytes":64},"config":{},
        "output_targets":[{"id":"slow","socket_path":path,"select":{"kinds":["data"],"surfaces":["shell.output"]}}]});
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let started = std::time::Instant::now();
    let result = child.wait_with_output().unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(result.status.success());
    let response: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(response["result"]["stdout"]["bytes_observed"], 2097152);
    assert_eq!(response["result"]["stdout"]["eof"], true);
    assert_eq!(response["result"]["stdout"]["excerpt"]["truncated"], true);
}

#[test]
fn sampled_publication_reduces_socket_content_without_changing_capture() {
    fn collect(mode: Option<&str>) -> (Vec<Value>, Value) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-tool-exec"))
            .arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut config = json!({"capture_directory":dir.path()});
        if let Some(mode) = mode { config["shell_output"] = json!(mode); }
        let request = json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"sample-call","operation":"exec",
            "input":{"command":"seq 1 3; sleep 0.05; seq 4 1000; sleep 0.05; seq 1 3 >&2; sleep 0.05; seq 4 1000 >&2","cwd":dir.path(),"timeout_seconds":5,"max_output_bytes":4096},"config":config,
            "output_targets":[{"id":"sample","socket_path":path,"select":{"kinds":["data"],"surfaces":["shell.output"]}}]});
        writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let stream = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("no publication: {e}"),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let events: Vec<Value> = BufReader::new(stream).lines().map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap()["values"][""].clone()).collect();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let response: Value = serde_json::from_slice(&result.stdout).unwrap();
        for stream in ["stdout", "stderr"] {
            let original = (1..=1000).map(|n| format!("{n}\n")).collect::<String>();
            assert_eq!(response["result"][stream]["excerpt"]["data"], original);
            assert_eq!(std::fs::read(dir.path().join(format!("{stream}.bin"))).unwrap(), original.as_bytes());
        }
        (events, response["result"].clone())
    }
    let (sampled, _) = collect(None);
    let (full, _) = collect(Some("full"));
    for stream in ["stdout", "stderr"] {
        let portions: Vec<_> = sampled.iter().filter(|e| e["stream"] == stream && e["event"] == "chunk").collect();
        assert_eq!(portions.len(), 4);
        assert_eq!(portions[0]["data"], "1\n");
        assert_eq!(portions[3]["data"], "998\n999\n1000\n");
        assert!(sampled.iter().any(|e| e["stream"] == stream && e["event"] == "omitted" && e["lines"] == 994));
        let text = full.iter().filter(|e| e["stream"] == stream).filter_map(|e| e["data"].as_str()).collect::<String>();
        assert_eq!(text, (1..=1000).map(|n| format!("{n}\n")).collect::<String>());
    }
    assert!(!full.iter().any(|e| e["event"] == "omitted"));
    let size = |events: &[Value]| serde_json::to_vec(events).unwrap().len();
    let content = |events: &[Value]| events.iter().filter_map(|e| e["data"].as_str()).map(str::len).sum::<usize>();
    assert!(content(&sampled) < content(&full) / 5);
    assert!(size(&sampled) < size(&full));
}
