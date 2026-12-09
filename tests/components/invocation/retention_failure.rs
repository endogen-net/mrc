use std::{io::{self, Read, Write}, sync::{Arc, Mutex}, path::Path};
use mrc_invocation::observation::{Observation, RetentionSelection};
use protocol::{error_store::Expected, observation::RetentionState, report::Frame};
use serde_json::{Value, json};
use base64::{Engine, engine::general_purpose::STANDARD};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> { self.0.lock().unwrap().extend_from_slice(bytes); Ok(bytes.len()) }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}
fn observer(selection: RetentionSelection, capture: Capture) -> Observation {
    let descriptor = protocol::error_store::Descriptor {
        observer: protocol::error_store::Emitter { component: "caller".into(), instance_id: mrc_reporting::fresh_id() },
        boundary_kind: protocol::error_store::BoundaryKind::MrcProcess,
        expected: Expected { component: None, trace_id: None, request_id: None, operation: None, executable: None }, source_exclusions: vec![],
    };
    let context = mrc_reporting::Reporter::with_writer("caller", "test", capture).context(None,None,None);
    Observation::begin(descriptor, selection, context)
}
fn attachment(bytes: &[u8]) -> Vec<u8> {
    let mut result = Vec::new(); let mut end = false;
    for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let frame: Frame = protocol::codec::decode(line, protocol::report::FRAME_BYTES).unwrap();
        match frame {
            Frame::Report(report) => { assert_eq!(report.code, protocol::report::RETENTION_FAILURE); assert_eq!(report.facts["retention"], "unconfirmed"); },
            Frame::Evidence(chunk) => { assert_eq!(chunk.offset, result.len() as u64); result.extend(STANDARD.decode(chunk.data_base64).unwrap()); },
            Frame::End(summary) => { assert_eq!(summary.bytes_emitted, result.len() as u64); end = true; },
        }
    }
    assert!(end); result
}
#[test]
fn original_binary_evidence_survives_two_callers_and_reaches_only_the_entry_receiver() {
    let original: Vec<u8> = (0..2_000_000).map(|i| (i % 256) as u8).collect();
    let emitted = Capture::default();
    let mut lower = observer(RetentionSelection::socket("/tmp/mrc-deliberately-absent-error/socket".into()).unwrap(), emitted.clone());
    for bytes in original.chunks(8192) { lower.stderr_bytes(bytes); }
    let summary = lower.finish(true, json!({"exit_code":1}));
    assert_eq!(summary.retention_state, RetentionState::Unconfirmed);
    let first = emitted.0.lock().unwrap().clone();
    assert_eq!(attachment(&first), original);

    let relayed = Capture::default();
    let mut middle = observer(RetentionSelection::disabled(), relayed.clone());
    // Fragment the header as well as evidence frames across reads.
    for chunk in first.chunks(17) { middle.stderr_bytes(chunk); }
    assert!(middle.retention_failed());
    assert!(!middle.archive_failed()); // Do not kill an emitter still transferring evidence.
    assert_eq!(middle.finish(true, json!({"exit_code":3})).retention_state, RetentionState::Unconfirmed);
    let second = relayed.0.lock().unwrap().clone();
    assert_eq!(attachment(&second), first);

    let received = Arc::new(Mutex::new((Value::Null, Vec::new())));
    let sink = received.clone();
    let terminal_output = Capture::default();
    let mut entry = observer(RetentionSelection::disabled(), terminal_output.clone());
    entry.on_retention_failure(move |facts, reader| {
        let mut target = sink.lock().unwrap(); target.0 = facts; reader.read_to_end(&mut target.1)?; Ok(())
    });
    for bytes in second.chunks(8192) { entry.stderr_bytes(bytes); }
    assert_eq!(entry.finish(true,json!({"exit_code":3})).retention_state, RetentionState::Unconfirmed);
    let received = received.lock().unwrap();
    assert_eq!(received.0["upstream_failure"],true);
    assert_eq!(attachment(&attachment(&received.1)), original);
    assert!(terminal_output.0.lock().unwrap().is_empty());
}
#[test]
fn no_selection_does_not_capture_or_escalate_an_ordinary_failure() {
    let output = Capture::default(); let mut observation = observer(RetentionSelection::disabled(),output.clone());
    observation.stderr_bytes(b"ordinary failure\n");
    assert_eq!(observation.finish(true,json!({"exit_code":1})).retention_state,RetentionState::Disabled);
    assert!(output.0.lock().unwrap().is_empty());
}
#[test]
fn lost_append_acknowledgement_retains_original_not_an_assertion_of_absent_storage() {
    use std::os::unix::net::UnixListener;
    let directory=tempfile::tempdir().unwrap();let socket=directory.path().join("error.sock");
    let listener=UnixListener::bind(&socket).unwrap();
    let server=std::thread::spawn(move || {
        let (mut stream,_)=listener.accept().unwrap();
        // Receive the append completely, but lose the acknowledgement.
        let mut request=Vec::new();loop {let mut byte=[0];stream.read_exact(&mut byte).unwrap();request.push(byte[0]);if byte[0]==b'\n'{break;}}
        let request:Value=serde_json::from_slice(&request).unwrap();assert_eq!(request["operation"],"append");
    });
    let output=Capture::default();let mut observation=observer(RetentionSelection::socket(socket).unwrap(),output.clone());
    observation.stderr_bytes(b"original cause\n");
    let summary=observation.finish(true,json!({"exit_code":1}));server.join().unwrap();
    assert_eq!(summary.retention_state,RetentionState::Unconfirmed);
    assert_eq!(attachment(&output.0.lock().unwrap()),b"original cause\n");
}
#[test]
fn ssh_selection_is_upstream_not_a_foreign_host_socket() {
    let ssh=protocol::interfaces::ssh::Connection{ssh_binary:"/usr/bin/ssh".into(),config_file:"/dev/null".into(),destination:"host-y".into()};
    let selection=RetentionSelection::socket("/host-x/error.sock".into()).unwrap();
    let command=mrc_invocation::command_selected(Path::new("/bin/remote"),&[],Some(&ssh),None,&selection).unwrap();
    let remote=command.get_args().last().unwrap().to_string_lossy();
    assert!(remote.contains("MRC_ERROR_UPSTREAM=1"));assert!(!remote.contains("/host-x/error.sock"));
    let disabled=mrc_invocation::command_selected(Path::new("/bin/remote"),&[],Some(&ssh),None,&RetentionSelection::disabled()).unwrap();
    assert!(!disabled.get_args().last().unwrap().to_string_lossy().contains("MRC_ERROR_UPSTREAM=1"));
}
#[cfg(feature="forward")]
#[tokio::test]
async fn archive_loss_interrupts_ordinary_wait_but_cleanup_still_drains_evidence() {
    use tokio::io::AsyncWriteExt;
    let output=Capture::default();let mut observation=observer(RetentionSelection::socket("/tmp/mrc-deliberately-absent-error/socket".into()).unwrap(),output);
    let (mut writer,mut reader)=tokio::io::duplex(1024);let mut eof=false;
    writer.write_all(b"first error\n").await.unwrap();
    let result=tokio::time::timeout(std::time::Duration::from_secs(2),observation.drain(&mut reader,&mut eof)).await.unwrap();
    assert!(result.is_err());assert!(!eof);
    writer.write_all(b"cleanup evidence\n").await.unwrap();drop(writer);
    observation.drain(&mut reader,&mut eof).await.unwrap();assert!(eof);
}
