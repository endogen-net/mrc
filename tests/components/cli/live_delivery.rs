fn reference(n:u64)->protocol::interfaces::mailbox::Reference{protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:n.try_into().unwrap()}}
use mrc_cli::{client,live};
use protocol::TraceId;
use mrc_wire_host::host::{self,Command,Reply};
use serde_json::json;
use tokio::{io::{AsyncBufReadExt,AsyncWriteExt,BufReader},net::UnixListener};

#[tokio::test]
async fn generic_live_delivery_preserves_target_identity_and_unfamiliar_payload() {
    let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("host.sock");
    let listener=UnixListener::bind(&socket).unwrap();
    let instance:TraceId=client::trace();let submission=client::trace();
    let payload=json!({"type":"future_owner_command","nested":{"value":42}});
    let expected=payload.clone();
    let server=tokio::spawn(async move {
        let (stream,_)=listener.accept().await.unwrap();let mut stream=BufReader::new(stream);
        let mut bytes=vec![];stream.read_until(b'\n',&mut bytes).await.unwrap();
        let request:host::Request=protocol::codec::decode(&bytes,host::MAX_REQUEST).unwrap();
        assert!(matches!(&request.command,Command::MailboxSubmit{invocation_id,submission_id,command,..} if *invocation_id==instance && *submission_id==submission && command==&expected));
        let response=host::Response{protocol:host::HostProtocol::MrcHost,version:host::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id:None,reply:Reply::Accepted{}};
        let mut bytes=protocol::codec::encode(&response,host::MAX_RESPONSE).unwrap();bytes.push(b'\n');
        stream.get_mut().write_all(&bytes).await.unwrap();
    });
    live::submit(&socket,reference(1),instance,submission,"future-owner".into(),1,payload).await.unwrap();server.await.unwrap();
}

#[tokio::test]
async fn lost_live_submission_reply_is_uncertain_and_not_retried() {
    let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("host.sock");
    let listener=UnixListener::bind(&socket).unwrap();
    let server=tokio::spawn(async move {
        let (stream,_)=listener.accept().await.unwrap();let mut stream=BufReader::new(stream);
        let mut bytes=vec![];stream.read_until(b'\n',&mut bytes).await.unwrap();drop(stream);
        assert!(tokio::time::timeout(std::time::Duration::from_millis(100),listener.accept()).await.is_err());
    });
    let failure=live::submit(&socket,reference(1),client::trace(),client::trace(),"future-owner".into(),1,json!({"type":"future_owner_command"})).await.unwrap_err();
    assert!(failure.uncertain);server.await.unwrap();
}
