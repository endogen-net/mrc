//! Real Host entry with isolated environment and storage; no operational services.
use std::{io::{BufRead, BufReader, Write}, os::unix::{fs::PermissionsExt, net::UnixStream}, path::Path, process::{Child, Command as ProcessCommand, Stdio}, time::{Duration, Instant}};
use protocol::{interfaces::host::*, validation::Validate};

fn command(root:&Path)->ProcessCommand {
    let mut cmd=ProcessCommand::new(env!("CARGO_BIN_EXE_mrcd"));
    cmd.env_remove("MRC_ERROR_SOCKET").env_remove("XDG_DATA_HOME")
        .env("HOME",root.join("home")).env("XDG_STATE_HOME",root.join("state"))
        .arg("--socket").arg(root.join("host.sock"));
    cmd
}
struct Host(Child);
impl Drop for Host {
    fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}
}
fn check_queue(mut cmd:ProcessCommand, root:&Path, database:Option<&Path>) {
    let mut host=Host(cmd.stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap());
    let deadline=Instant::now()+Duration::from_secs(5);
    let mut socket=loop {
        if let Ok(socket)=UnixStream::connect(root.join("host.sock")){break socket;}
        assert!(host.0.try_wait().unwrap().is_none(),"Host exited before readiness");
        assert!(Instant::now()<deadline,"Host readiness timed out");
        std::thread::sleep(Duration::from_millis(10));
    };
    socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    socket.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    let id=uuid::Uuid::new_v4().to_string();
    let create=Request{request_id:id.parse().unwrap(),protocol:HostProtocol::MrcHost,version:VERSION,trace_id:id.parse().unwrap(),command:Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueCreate{name:None}}};
    writeln!(socket,"{}",serde_json::to_string(&create).unwrap()).unwrap();
    let mut line=String::new();BufReader::new(&mut socket).read_line(&mut line).unwrap();
    let created:Response=serde_json::from_str(&line).unwrap();created.validate().unwrap();
    let Some(database)=database else {
        assert!(matches!(created.reply,Reply::Error{code,..} if code.as_str()=="queue_unconfigured"));
        let mut direct=UnixStream::connect(root.join("host.sock")).unwrap();
        let open=Request{command:Command::OpenSession{},..create};
        writeln!(direct,"{}",serde_json::to_string(&open).unwrap()).unwrap();
        let mut response=String::new();
        BufReader::new(direct).read_line(&mut response).unwrap();
        assert!(matches!(serde_json::from_str::<Response>(&response).unwrap().reply,Reply::SessionOpened{..}));
        assert!(!root.join("home/.local/share/mrc/queue.sqlite").exists());
        return;
    };
    let Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Created{queue_id}}=created.reply else{panic!("Queue create: {line}")};
    let mut socket=UnixStream::connect(root.join("host.sock")).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    socket.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    let request=Request{request_id:id.parse().unwrap(),protocol:HostProtocol::MrcHost,version:VERSION,trace_id:id.parse().unwrap(),command:Command::QueueStatus{queue_id,after_number:0,limit:16}};
    writeln!(socket,"{}",serde_json::to_string(&request).unwrap()).unwrap();
    let mut line=String::new();BufReader::new(socket).read_line(&mut line).unwrap();
    let response:Response=serde_json::from_str(&line).unwrap();response.validate().unwrap();
    assert_eq!(response.request_id,request.request_id);
    assert_eq!(response.trace_id,request.trace_id);
    match response.reply {
        Reply::Queue{status}=>{assert_eq!(status.pending_count,0);assert!(!status.enabled);assert!(!status.autostart);},
        _=>panic!("Queue unavailable: {line}"),
    }
    assert!(database.is_file());
    assert_eq!(std::fs::metadata(database).unwrap().permissions().mode()&0o777,0o600);
}
#[test]
fn explicit_override_does_not_require_home_or_xdg(){
    let root=tempfile::tempdir().unwrap();let database=root.path().join("explicit.sqlite");
    let mut cmd=command(root.path());cmd.env_remove("HOME").env("XDG_DATA_HOME","relative-invalid").arg("--queue-database").arg(&database);
    check_queue(cmd,root.path(),Some(&database));
    assert!(!root.path().join("home").exists());
}

#[test]
fn host_without_queue_still_opens_a_session() {
    let root=tempfile::tempdir().unwrap();
    check_queue(command(root.path()),root.path(),None);
}
