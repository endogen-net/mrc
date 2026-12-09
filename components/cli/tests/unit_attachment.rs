use mrc_cli::attachment::{self,Attachment};
use protocol::{TraceId, codec};
use mrc_wire_host::host::{self,ActivityInfo,ActivityState,Command,Reply};
use tokio::{io::{AsyncBufReadExt,AsyncWriteExt,BufReader},net::UnixListener};
fn id(n:u8)->TraceId {format!("12345678-1234-4234-8234-{n:012}").parse().unwrap()}
async fn discover(states:&[ActivityState],open:Option<TraceId>)->Attachment {
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("host.sock");let listener=UnixListener::bind(&path).unwrap();
    let activities:Vec<_>=states.iter().enumerate().map(|(n,state)|ActivityInfo{invocation_id:id(n as u8+1),session_id:Some("goal".into()),state:*state,result:None,mailbox_retirement:None,live_source:None}).collect();
    let server=tokio::spawn(async move{
        loop {
            let (stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);let mut line=String::new();reader.read_line(&mut line).await.unwrap();
            let request:host::Request=codec::decode(line.as_bytes(),host::MAX_REQUEST).unwrap();
            let reply=match request.command {
                Command::SessionExecution{session_id}=>{
                    let active=activities.iter().find(|a|matches!(a.state,ActivityState::Running|ActivityState::Cancelling));
                    let interaction=activities.iter().find(|a|Some(a.invocation_id)==open).cloned();
                    Reply::SessionExecution{session_id,unit_id:active.map(|a|a.invocation_id),interactions:interaction.into_iter().collect(),control_target:open}
                },
                Command::List{..}=>Reply::Activities{activities:activities.clone(),next_after:None},
                Command::Inspect{invocation_id}=>Reply::Activity{execution:host::ExecutionInfo{unit_id:Some(id(1)),coordinator:invocation_id==id(1),order:1},activity:activities.iter().find(|a|a.invocation_id==invocation_id).unwrap().clone(),queued:false,output_targets:vec![]},
                Command::MailboxInspect{invocation_id} if open==Some(invocation_id)=>Reply::Mailbox{position:None,invocation_id,component:"run".into(),closed:false,pending:vec![],acknowledged:vec![]},
                Command::MailboxInspect{..}=>Reply::Error{code:"not_found".parse().unwrap(),uncertain:false},
                _=>panic!("unexpected request"),
            };
            let response=host::Response{request_id:request.request_id,report_id:if matches!(&reply,Reply::Error{..}){Some(uuid::Uuid::new_v4().to_string())}else{None},protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:request.trace_id,reply};
            let mut bytes=codec::encode(&response,host::MAX_RESPONSE).unwrap();bytes.push(b'\n');reader.get_mut().write_all(&bytes).await.unwrap();
        }
    });
    let result=attachment::discover(&path,"goal").await.unwrap();server.abort();result
}
#[tokio::test]
async fn active_child_not_coordinator_or_waiting_unit_receives_steering() {
    let result=discover(&[ActivityState::Running,ActivityState::Running,ActivityState::Waiting],Some(id(2))).await;
    assert!(matches!(result,Attachment::Selected{activity,accepts_steering:true} if activity.invocation_id==id(2)));
}
#[tokio::test]
async fn between_children_coordinator_does_not_accept_steering() {
    assert!(matches!(discover(&[ActivityState::Running,ActivityState::Waiting],None).await,Attachment::Between{unit_id} if unit_id==id(1)));
}
#[tokio::test]
async fn waiting_and_interrupted_are_not_running_interactions() {
    assert!(matches!(discover(&[ActivityState::Waiting,ActivityState::Interrupted],None).await,Attachment::Idle));
}
