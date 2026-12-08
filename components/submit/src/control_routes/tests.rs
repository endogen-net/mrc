use super::*;
use tokio::net::UnixListener;
fn trace(n:u8)->TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
fn control(path:&std::path::Path)->Option<mailbox::Binding>{Some(mailbox::Binding{mailbox_id:protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},socket_path:path.display().to_string(),invocation_id:trace(1),session_id:Some("session".into())})}
fn endpoint(remote:bool)->Endpoint{Endpoint{client:None,command:"/unused-run".into(),args:vec!["invoke".into()],discovery:None,ssh:remote.then(||protocol::interfaces::ssh::Connection{ssh_binary:"/usr/bin/ssh".into(),destination:"test".into(),config_file:"/unused-ssh-config".into()})}}
#[tokio::test]
async fn absent_and_local_mailboxes_need_no_provisioning() {
    let stop=CancellationToken::new();
    assert!(prepare(None,&endpoint(true),trace(1),&stop).await.unwrap().is_none());
    let selected=control(std::path::Path::new("/no-service.sock"));
    let result=prepare(selected.clone(),&endpoint(false),trace(1),&stop).await.unwrap();
    assert_eq!(serde_json::to_value(result).unwrap(),serde_json::to_value(selected).unwrap());
}
#[tokio::test]
async fn another_execution_is_rejected_without_connecting() {
    let failure=prepare(control(std::path::Path::new("/no-service.sock")),&endpoint(true),trace(2),&CancellationToken::new()).await.err().expect("wrong target");
    assert_eq!(failure.code,"input_invalid");assert!(!failure.uncertain);
}
#[tokio::test]
async fn remote_address_is_correlated_validated_and_never_retried() {
    for case in ["success","eof","correlation","invocation","path","variant","rejected"] {
        let directory=tempfile::tempdir().unwrap();let path=directory.path().join("control.sock");
        let listener=UnixListener::bind(&path).unwrap();
        let server=tokio::spawn(async move{
            let(stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);let mut bytes=Vec::new();
            reader.read_until(b'\n',&mut bytes).await.unwrap();
            let request:mailbox::Request=protocol::codec::decode(&bytes,mailbox::MAX_FRAME).unwrap();
            assert!(matches!(request.command,mailbox::Command::Route{instance_id,..} if instance_id==trace(1)));
            let reply=match case {
                "variant"=>mailbox::Reply::Accepted,
                "rejected"=>mailbox::Reply::Error{code:"conflict".parse().unwrap(),uncertain:false},
                _=>mailbox::Reply::Routed{mailbox_id:protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},instance_id:if case=="invocation"{trace(2)}else{trace(1)},socket_path:if case=="path"{"relative"}else{"/remote/mailbox.sock"}.into()},
            };
            let response=mailbox::Response{protocol:mailbox::Protocol::MrcMailbox,version:mailbox::VERSION,trace_id:trace(1),request_id:if case=="correlation"{trace(3)}else{request.request_id},report_id:if case=="rejected"{Some(trace(4).to_string())}else{None},reply};
            if case!="eof"{let mut bytes=serde_json::to_vec(&response).unwrap();bytes.push(b'\n');reader.get_mut().write_all(&bytes).await.unwrap();}
            drop(reader);
            assert!(tokio::time::timeout(std::time::Duration::from_millis(30),listener.accept()).await.is_err(),"unexpected retry");
        });
        let result=prepare(control(&path),&endpoint(true),trace(1),&CancellationToken::new()).await;
        if case=="success"{
            let selected=result.unwrap().unwrap();assert_eq!(selected.socket_path,"/remote/mailbox.sock");assert_eq!(selected.invocation_id,trace(1));assert_eq!(selected.session_id.as_deref(),Some("session"));
        }else{
            let failure=result.err().expect("rejected exchange");assert_eq!(failure.code,"dependency_error","{case}");assert_eq!(failure.facts["phase"],"mailbox_provisioning");
            if case=="rejected"{assert!(!failure.uncertain);assert_eq!(failure.causes,vec![trace(4).to_string()]);}
        }
        server.await.unwrap();
    }
}
#[tokio::test]
async fn cancellation_before_submission_has_no_effects() {
    let stop=CancellationToken::new();stop.cancel();
    let failure=prepare(control(std::path::Path::new("/no-service.sock")),&endpoint(true),trace(1),&stop).await.err().expect("cancelled");
    assert_eq!(failure.code,"cancelled");assert!(!failure.uncertain);
}
