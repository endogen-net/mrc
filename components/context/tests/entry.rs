use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value, json};
use std::{io::{Read, Write}, process::{Child, Command, Stdio},
    time::{Duration, Instant}};

const BIN: &str = env!("CARGO_BIN_EXE_mrc-context");
const LIMIT: usize = 16 * 1024 * 1024;

fn valid() -> Value {
    let source = json!({"endpoint":{"command":"/does/not/exist/mrc-source", "args":["invoke"]},
        "config":{"database_path":"/does/not/exist/store.db"}});
    json!({"trace_id":"11111111-1111-4111-8111-111111111111","protocol":"mrc-component", "version":1, "operation":"build", "request_id":"correlation",
        "input":{"scope_id":"s", "prompt":"secret-prompt", "policies":[]},
        "config":{"state":source, "understanding":source, "policy":source,
            "replay_format":"openai_responses_v1", "budget_bytes":1}})
}
fn spawn(args: &[&str]) -> Child {
    Command::new(BIN).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}
fn wait(mut child: Child) -> std::process::Output {
    let until = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > until { child.kill().unwrap(); panic!("entry did not settle"); }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}
fn run(args: &[&str], bytes: &[u8]) -> std::process::Output {
    let mut child = spawn(args);
    if let Some(mut stdin) = child.stdin.take() { let _ = stdin.write_all(bytes); }
    wait(child)
}
fn line(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap(); bytes.push(b'\n'); bytes
}


fn record(output: &std::process::Output, exit: i32) -> Value {
    assert_eq!(output.status.code(), Some(exit)); assert!(output.stdout.is_empty());
    let typed: mrc_discovery_protocol::report::Report = mrc_discovery_protocol::codec::decode(&output.stderr, 8192).unwrap();
    let r=serde_json::to_value(typed).unwrap();
    assert_eq!(r["protocol"],"mrc-message"); assert_eq!(r["component"],"mrc-context");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("secret-prompt")); r
}
#[test]
fn static_discovery_and_cli() {
    let output=run(&["describe","--json"],b"ignored"); assert!(output.status.success()); assert!(output.stderr.is_empty());
    let d:Value=serde_json::from_slice(&output.stdout).unwrap(); let c=&d["contracts"][0];
    assert_eq!(c["request"]["x-modes"],json!(["invoke"])); assert_eq!(c["execution"]["requests_per_process"],1);
    assert!(c["response"]["properties"].get("status").is_none());
    assert!(run(&["--help"],b"").status.success()); assert!(run(&["--version"],b"").status.success());
    for args in [vec![],vec!["describe"],vec!["invoke","--stream"],vec!["invoke","--bogus"]] { assert_eq!(record(&run(&args,b""),2)["code"],"invalid_cli"); }
}
#[test]
fn failures_are_stderr_only_and_echo_valid_correlation() {
    let r=record(&run(&["invoke"],&line(&valid())),1); assert_eq!(r["code"],"source_start_failed"); assert_eq!(r["request_id"],"correlation");
    let mut v=valid();v["unknown-secret"]=json!("do not log me");
    assert!(record(&run(&["invoke"],&line(&v)),2).get("request_id").is_none());
    v["request_id"]=json!(null); assert!(record(&run(&["invoke"],&line(&v)),2).get("request_id").is_none());
}
#[test]
fn host_composed_output_targets_do_not_panic() {
    let mut request=valid();
    select_output(&mut request,"cli.messages","/does/not/exist/messages.sock",&["error","warning"]);
    request["result_delivery"]=json!("targets");
    assert_eq!(record(&run(&["invoke"],&line(&request)),1)["code"],"source_start_failed");
    for (field,value) in [("id","invalid/id"),("socket_path","relative.sock")] {
        let mut invalid=request.clone();
        invalid["output_targets"][0][field]=json!(value);
        assert_eq!(record(&run(&["invoke"],&line(&invalid)),2)["code"],"input_invalid");
    }
}
#[test]
fn first_frame_only_and_framing_rejections() {
    for frame in [b"{bad}\n".as_slice(),b"\xff\n",b"\n",b"[]\n",b"{\"x\":1,\"x\":2}\n"] {
        let mut input=frame.to_vec();input.extend(line(&valid())); assert_eq!(record(&run(&["invoke"],&input),2)["code"],"input_invalid");
    }
    for frame in [b"".as_slice(),b"{}"] {assert_eq!(record(&run(&["invoke"],frame),2)["code"],"input_framing_failed");}
    let mut exact=vec![b' ';LIMIT];exact[0]=b'{';exact[1]=b'}';exact.push(b'\n');
    assert_eq!(record(&run(&["invoke"],&exact),2)["code"],"input_invalid");exact.insert(2,b' ');
    assert_eq!(record(&run(&["invoke"],&exact),2)["code"],"input_framing_failed");
    let mut extra=line(&valid());extra.extend(b"unterminated ignored"); assert_eq!(record(&run(&["invoke"],&extra),1)["code"],"source_start_failed");
}
#[test]
fn newline_not_eof_completes_request() {
    let mut child=spawn(&["invoke"]);child.stdin.as_mut().unwrap().write_all(&line(&valid())).unwrap();
    assert_eq!(record(&wait(child),1)["code"],"source_start_failed");
}
#[test]
fn required_delivery_failure_exits_three() {
    let child=Command::new(BIN).args(["describe","--json"]).stdout(std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap()).stderr(Stdio::piped()).spawn().unwrap();let o=wait(child);assert_eq!(o.status.code(),Some(3));
    let mut child=spawn(&["invoke"]);drop(child.stderr.take());child.stdin.take().unwrap().write_all(&line(&valid())).unwrap();assert_eq!(wait(child).status.code(),Some(3));
}
#[test]
fn signals_settle_input_acquisition() {
    for signal in [libc::SIGINT,libc::SIGTERM] {
        let mut child=spawn(&["invoke"]);child.stdin.as_mut().unwrap().write_all(b"partial").unwrap();
        std::thread::sleep(Duration::from_millis(100));assert_eq!(unsafe {libc::kill(child.id() as i32,signal)},0);
        assert_eq!(record(&wait(child),1)["outcome"],"cancelled");
    }
}
#[test]
fn optional_sockets_are_independent_and_secret_safe() {
    use std::os::unix::net::UnixListener;
    let path=std::env::temp_dir().join(format!("context-errors-{}.sock",std::process::id()));let listener=UnixListener::bind(&path).unwrap();
    let mut v=valid();select_output(&mut v,"error_socket",&(path),&["error","warning"]);
    let output=run(&["invoke"],&line(&v));let (mut socket,_)=listener.accept().unwrap();socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut copy=Vec::new();socket.read_to_end(&mut copy).unwrap();error_test::assert_projections(&socket_payloads(&copy),&output.stderr);record(&output,1);std::fs::remove_file(path).unwrap();
    select_output(&mut v,"error_socket",&("/absent/context-error.sock"),&["error","warning"]);select_output(&mut v,"observation",&("/absent/context-observe.sock"),&["diagnostic"]);
    assert_eq!(record(&run(&["invoke"],&line(&v)),1)["code"],"source_start_failed");
    v["error_socket"]=json!(null);assert_eq!(record(&run(&["invoke"],&line(&v)),2)["code"],"error_socket_invalid");
}
#[test]
fn stalled_required_stderr_is_bounded_delivery_failure() {
    use std::os::fd::{AsRawFd,OwnedFd};use std::os::unix::net::UnixStream;
    let (_reader,writer)=UnixStream::pair().unwrap();let small:libc::c_int=4096;
    unsafe {libc::setsockopt(writer.as_raw_fd(),libc::SOL_SOCKET,libc::SO_SNDBUF,(&small as *const libc::c_int).cast(),std::mem::size_of_val(&small) as _);}
    writer.set_nonblocking(true).unwrap();let mut sink=&writer;while sink.write(&[b'x';4096]).is_ok() {}
    let fd:OwnedFd=writer.into();let mut child=Command::new(BIN).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::from(fd)).spawn().unwrap();
    let start=Instant::now();child.stdin.take().unwrap().write_all(&line(&valid())).unwrap();assert_eq!(wait(child).status.code(),Some(3));assert!(start.elapsed()<Duration::from_secs(8));
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}

fn message_lines(bytes:&[u8])->Vec<serde_json::Value> { std::str::from_utf8(bytes).unwrap().lines().map(|line|serde_json::from_str(line).unwrap()).collect() }
fn socket_payloads(bytes:&[u8])->Vec<serde_json::Value> {message_lines(bytes).into_iter().map(|record| {assert_eq!(record["protocol"],"mrc-output");record["values"][""].clone()}).collect()}
