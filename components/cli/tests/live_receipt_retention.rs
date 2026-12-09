use mrc_cli::{client,live::{Commands,Delivery}};
use mrc_wire_host::host as h;
use protocol::interfaces::mailbox as m;
use serde_json::json;
use tokio::{io::{AsyncBufReadExt,AsyncWriteExt,BufReader},net::UnixListener};

#[tokio::test]
async fn one_shot_receipts_release_without_claiming_consumption_or_replaying_on_loss(){
 for via_host in [false,true]{for mode in ["retained","released","release_lost"]{
  let dir=tempfile::tempdir().unwrap();let path=dir.path().join("live.sock");let listener=UnixListener::bind(&path).unwrap();
  let instance=client::trace();let submission=client::trace();
  let mailbox_id=m::Reference{service_id:client::trace(),allocation:1.try_into().unwrap()};
  let correlation=m::LiveCorrelation{mailbox_id,instance_id:instance,submission_id:submission,interface:"widget".into(),version:1,operation:"notice".into()};
  let expected=correlation.clone();
  let server=tokio::spawn(async move{
   for phase in 0..if mode=="retained"{1}else{2}{
    let (stream,_)=listener.accept().await.unwrap();let mut stream=BufReader::new(stream);let mut bytes=vec![];stream.read_until(b'\n',&mut bytes).await.unwrap();
    let mut bytes=if via_host{
     let request:h::Request=protocol::codec::decode(&bytes,h::MAX_REQUEST).unwrap();
     match request.command{
      h::Command::MailboxSubmit{mailbox_id:address,invocation_id,submission_id,..} if phase==0=>{assert_eq!(address,mailbox_id);assert_eq!(invocation_id,instance);assert_eq!(submission_id,submission);},
      h::Command::LiveReleaseSubmission{set_id:None,correlation} if phase==1=>assert_eq!(correlation,expected),
      _=>panic!("expected one submit followed by explicit release"),
     }
     if phase==1&&mode=="release_lost"{drop(stream);break;}
     protocol::codec::encode(&h::Response{protocol:h::HostProtocol::MrcHost,version:h::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id:None,reply:h::Reply::Accepted{}},h::MAX_RESPONSE).unwrap()
    }else{
     let request:m::Request=protocol::codec::decode(&bytes,m::MAX_FRAME).unwrap();
     match request.command{
      m::Command::Submit{mailbox_id:address,instance_id,submission_id,..} if phase==0=>{assert_eq!(address,mailbox_id);assert_eq!(instance_id,instance);assert_eq!(submission_id,submission);},
      m::Command::ReleaseSubmission{correlation} if phase==1=>assert_eq!(correlation,expected),
      _=>panic!("expected one submit followed by explicit release"),
     }
     if phase==1&&mode=="release_lost"{drop(stream);break;}
     protocol::codec::encode(&m::Response{protocol:m::Protocol::MrcMailbox,version:m::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id:None,reply:m::Reply::Accepted},m::MAX_FRAME).unwrap()
    };
    bytes.push(b'\n');stream.get_mut().write_all(&bytes).await.unwrap();
   }
   assert!(tokio::time::timeout(std::time::Duration::from_millis(30),listener.accept()).await.is_err(),"no replay or implicit observation");
  });
  let description=m::LiveDescription{component:"widget".into(),interface:"widget".into(),version:1,response:None,max_response_bytes:None,
   schema:json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","properties":{"type":{"const":"notice"}},"required":["type"],"additionalProperties":false})};
  let delivery=if via_host{Delivery::Host(path)}else{Delivery::Mailbox(path)};
  let commands=Commands::bound("widget".into(),instance,mailbox_id,description,delivery).unwrap();
  let result=if mode=="retained"{commands.call("notice",json!({}),submission).await}else{commands.call_consuming("notice",json!({}),submission).await};
  if mode=="release_lost"{
   let error=result.unwrap_err();assert_eq!(error.facts["delivery"],"accepted");assert_eq!(error.facts["submission_release"],"unconfirmed");assert_eq!(error.facts["live_correlation"],json!(correlation));
  }else{
   let result=result.unwrap();assert_eq!(result["delivery"],"accepted");assert_eq!(result["consumption"],"unobserved");assert_eq!(result["application"],"unobserved");assert_eq!(result["receipt_retention"],mode);
  }
  server.await.unwrap();
 }}
}
