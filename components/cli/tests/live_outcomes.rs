fn reference(n:u64)->protocol::interfaces::mailbox::Reference{protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:n.try_into().unwrap()}}
use mrc_cli::{client,live::{Commands,Delivery}};
use protocol::interfaces::mailbox as m;
use serde_json::json;
use tokio::{net::UnixListener,io::{AsyncBufReadExt,AsyncWriteExt,BufReader}};

#[tokio::test]
async fn owner_replies_validate_schema_and_keep_failure_or_incomplete_distinct(){
 for consuming in [false,true] {
 for case in 0..5 {
  let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("owner.sock");let listener=UnixListener::bind(&socket).unwrap();
  let instance=client::trace();let submission=client::trace();let report=client::trace();
  let correlation=m::LiveCorrelation{mailbox_id:reference(1),instance_id:instance,submission_id:submission,interface:"widget".into(),version:1,operation:"resize".into()};
  let expected=correlation.clone();
  let server=tokio::spawn(async move {
   let exchanges=if consuming && matches!(case,0|2|4){3}else{2};
   for n in 0..exchanges {
    let (socket,_)=listener.accept().await.unwrap();let mut socket=BufReader::new(socket);let mut bytes=vec![];
    socket.read_until(b'\n',&mut bytes).await.unwrap();let request:m::Request=protocol::codec::decode(&bytes,m::MAX_FRAME).unwrap();
    let reply=if n==0 {
     assert!(matches!(request.command,m::Command::Submit{instance_id,submission_id,interface,version:1,command,..} if instance_id==instance&&submission_id==submission&&interface=="widget"&&command==json!({"type":"resize","size":4})));
     m::Reply::Accepted
    }else if n==2 {
     assert!(matches!(request.command,m::Command::ReleaseSubmission{correlation} if correlation==expected));
     if case==4{m::Reply::Error{code:"dependency_error".parse().unwrap(),uncertain:true}}else{m::Reply::Accepted}
    }else{
     assert!(matches!(request.command,m::Command::Observe{correlation,..} if correlation==expected));
     let outcome=match case {
      0|4=>Some(m::LiveOutcome::Result{value:json!({"count":4})}),
      1=>Some(m::LiveOutcome::Result{value:json!({"count":"invalid"})}),
      2=>Some(m::LiveOutcome::Failure{code:"dependency_error".parse().unwrap(),uncertain:true,report_id:Some(report)}),
      _=>None,
     };
     m::Reply::Observation{observation:m::LiveObservation{correlation:expected.clone(),closed:case==3,consumed:true,response_promised:true,outcome}}
    };
    let mut bytes=protocol::codec::encode(&m::Response{protocol:m::Protocol::MrcMailbox,version:m::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id:None,reply},m::MAX_FRAME).unwrap();bytes.push(b'\n');socket.get_mut().write_all(&bytes).await.unwrap();
   }
  });
  let d=m::LiveDescription{component:"unfamiliar-owner".into(),interface:"widget".into(),version:1,
   schema:json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"owner_reply","properties":{"type":{"const":"resize"},"size":{"type":"integer"}},"required":["type","size"],"additionalProperties":false}),
   response:Some(json!({"x-mrc-operation-results":{"resize":{"type":"object","properties":{"count":{"type":"integer"}},"required":["count"],"additionalProperties":false}}})),max_response_bytes:Some(1024)};
  let commands=Commands::bound("unfamiliar-owner".into(),instance,reference(1),d,Delivery::Mailbox(socket)).unwrap();
  let result=if consuming{commands.call_consuming("resize",json!({"size":4}),submission).await}else{commands.call("resize",json!({"size":4}),submission).await};
  match case {
   0=>assert_eq!(result.unwrap(),json!({"count":4})),
   4 if !consuming=>assert_eq!(result.unwrap(),json!({"count":4})),
   4=>{let error=result.unwrap_err();assert_eq!(error.facts["outcome_release"],"unconfirmed");assert_eq!(error.facts["owner_outcome"],json!(Some(m::LiveOutcome::Result{value:json!({"count":4})})));},
   1=>{let error=result.unwrap_err();assert_eq!(error.code.as_str(),"dependency_error");assert!(error.uncertain);},
   2=>{let error=result.unwrap_err();assert_eq!(error.causes,vec![report.to_string()]);assert!(error.uncertain);assert_eq!(error.facts["live_correlation"],json!(correlation));},
   _=>{let result=result.unwrap();assert_eq!(result["terminal_result"],"unobserved");assert_eq!(result["observation"]["closed"],true);},
  }
  server.await.unwrap();
 }
 }
}

#[tokio::test]
async fn unsupported_and_invalid_live_operations_reach_the_selected_boundary_once(){
 let directory=tempfile::tempdir().unwrap();let socket=directory.path().join("mailbox.sock");
 let listener=UnixListener::bind(&socket).unwrap();let instance=client::trace();
 let server=tokio::spawn(async move {
  for expected in [json!({"type":"future_operation"}),json!({"type":"set_reasoning_effort","effort":"future-effort"})] {
   let (stream,_)=listener.accept().await.unwrap();let mut stream=BufReader::new(stream);let mut bytes=vec![];
   stream.read_until(b'\n',&mut bytes).await.unwrap();
   let request:m::Request=protocol::codec::decode(&bytes,m::MAX_FRAME).unwrap();
   assert!(matches!(request.command,m::Command::Submit{instance_id,command,..} if instance_id==instance&&command==expected));
   let response=m::Response{protocol:m::Protocol::MrcMailbox,version:m::VERSION,trace_id:request.trace_id,request_id:request.request_id,report_id:None,
    reply:m::Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:false}};
   let mut bytes=protocol::codec::encode(&response,m::MAX_FRAME).unwrap();bytes.push(b'\n');stream.get_mut().write_all(&bytes).await.unwrap();
  }
 });
 let commands=Commands::bound("run".into(),instance,reference(1),protocol::interfaces::run::live_description(),Delivery::Mailbox(socket)).unwrap();
 tokio::time::timeout(std::time::Duration::from_secs(5),async {
  for (operation,input) in [("future_operation",json!({})),("set_reasoning_effort",json!({"effort":"future-effort"}))] {
   let failure=commands.call_consuming(operation,input,client::trace()).await.unwrap_err();
   assert_eq!(failure.code.as_str(),"input_invalid");assert!(!failure.uncertain);
   assert_eq!(failure.facts["live_correlation"]["instance_id"],json!(instance));
  }
  server.await.unwrap();
 }).await.unwrap();
}

#[tokio::test]
async fn generic_frontend_releases_each_reply_before_the_next_call(){
 use mrc_cli::command_frontend::{Catalogue,Resolution};
 let dir=tempfile::tempdir().unwrap();let path=dir.path().join("owner.sock");
 let listener=UnixListener::bind(&path).unwrap();let instance=client::trace();
 let server=tokio::spawn(async move {
  // A one-slot bounded peer: every new submission requires the previous
  // outcome to have been explicitly released. More calls than the audited
  // three-call exhaustion threshold exercise the actual generic caller.
  for _ in 0..8 {
   let mut correlation=None;
   for phase in 0..3 {
    let (stream,_)=listener.accept().await.unwrap();let mut stream=BufReader::new(stream);let mut bytes=vec![];
    stream.read_until(b'\n',&mut bytes).await.unwrap();
    let request:m::Request=protocol::codec::decode(&bytes,m::MAX_FRAME).unwrap();
    let reply=match (phase,request.command) {
     (0,m::Command::Submit{instance_id,submission_id,interface,version,command,..})=>{
      assert_eq!(instance_id,instance);assert_eq!(command,json!({"type":"read"}));
      correlation=Some(m::LiveCorrelation{mailbox_id:reference(1),instance_id,submission_id,interface,version,operation:"read".into()});m::Reply::Accepted
     },
     (1,m::Command::Observe{correlation:observed,..})=>{
      assert_eq!(Some(&observed),correlation.as_ref());
      m::Reply::Observation{observation:m::LiveObservation{correlation:observed,closed:false,consumed:true,response_promised:true,outcome:Some(m::LiveOutcome::Result{value:json!({"ok":true})})}}
     },
     (2,m::Command::ReleaseSubmission{correlation:released})=>{assert_eq!(Some(&released),correlation.as_ref());m::Reply::Accepted},
     _=>panic!("expected submit, observe, then release without replay"),
    };
    let response=m::Response{protocol:m::Protocol::MrcMailbox,version:m::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id:None,reply};
    let mut bytes=protocol::codec::encode(&response,m::MAX_FRAME).unwrap();bytes.push(b'\n');stream.get_mut().write_all(&bytes).await.unwrap();
   }
  }
 });
 let description=m::LiveDescription{component:"widget".into(),interface:"widget".into(),version:1,
  schema:json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"owner_reply","properties":{"type":{"const":"read"}},"required":["type"],"additionalProperties":false}),
  response:Some(json!({"x-mrc-operation-results":{"read":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}}})),max_response_bytes:Some(262144)};
 let mut catalogue=Catalogue::default();catalogue.bind_live(Commands::bound("widget".into(),instance,reference(1),description,Delivery::Mailbox(path)).unwrap()).unwrap();
 tokio::time::timeout(std::time::Duration::from_secs(10),async {
  for _ in 0..8 {
   let Some(Resolution::Invoke(call))=catalogue.resolve("/live widget read {}")else{panic!("invocation")};
   let rendered=call.execute().await;assert!(rendered.contains("\"ok\": true"),"{rendered}");
  }
  server.await.unwrap();
 }).await.unwrap();
}
