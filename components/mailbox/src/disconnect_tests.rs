//! Focused abandoned-observer regressions. These do not invoke a provider or SSH.
use super::*;
use protocol::validation::Validate;
use std::time::Duration;

fn id(n:usize)->protocol::TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
fn request(command:Command)->Request{Request{protocol:Protocol::MrcMailbox,version:VERSION,request_id:id(8),trace_id:id(9),command}}
fn accepted(reply:Reply){assert!(matches!(reply,Reply::Accepted),"{reply:?}");}
fn fixture()->(Shared,Reference,Reference,LiveCorrelation){
 let state=Shared::default();
 let Reply::CreatedSet{set_id}=dispatch(&state,Command::CreateSet{},true)else{panic!("set")};
 let Reply::Created{mailbox_id,..}=dispatch(&state,Command::Create{instance_id:id(1),component:"counter".into(),set_id:Some(set_id)},true)else{panic!("mailbox")};
 let description=LiveDescription{
  component:"counter".into(),interface:"counter-live".into(),version:1,
  schema:serde_json::json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"owner_reply","properties":{"type":{"const":"peek"}},"required":["type"],"additionalProperties":false}),
  response:Some(serde_json::json!({"x-mrc-operation-results":{"peek":{"type":"object"}}})),max_response_bytes:Some(1024),
 };
 accepted(dispatch(&state,Command::PublishDescription{mailbox_id,instance_id:id(1),description},false));
 accepted(dispatch(&state,Command::Submit{mailbox_id,instance_id:id(1),submission_id:id(2),interface:"counter-live".into(),version:1,command:serde_json::json!({"type":"peek"})},true));
 let correlation=LiveCorrelation{mailbox_id,instance_id:id(1),submission_id:id(2),interface:"counter-live".into(),version:1,operation:"peek".into()};
 (state,set_id,mailbox_id,correlation)
}
fn polls(state:&Shared,set_id:Reference,mailbox_id:Reference,correlation:&LiveCorrelation,wait_ms:u16)->Vec<Command>{
 let cursor=state.lock().unwrap().snapshot(set_id).unwrap().cursor;
 vec![Command::Discover{set_id,after:Some(cursor),wait_ms},Command::Observe{correlation:correlation.clone(),wait_ms},
  Command::AwaitConsumption{mailbox_id,instance_id:id(1),submission_id:id(2),wait_ms}]
}
async fn begin(state:&Shared,command:Command,owner:bool)->(UnixStream,tokio::task::JoinHandle<io::Result<()>>){
 let(server,mut client)=UnixStream::pair().unwrap();
 let mut bytes=protocol::codec::encode(&request(command),MAX_FRAME).unwrap();bytes.push(b'\n');
 client.write_all(&bytes).await.unwrap();
 let state=state.clone();
 (client,tokio::spawn(connection(server,state,owner,"/unused/consumer.sock".into())))
}
async fn finish(client:UnixStream,task:tokio::task::JoinHandle<io::Result<()>>)->Response{
 let mut bytes=Vec::new();
 tokio::time::timeout(Duration::from_secs(2),BufReader::new(client).read_until(b'\n',&mut bytes)).await.unwrap().unwrap();
 task.await.unwrap().unwrap();
 let response:Response=protocol::codec::decode(&bytes,MAX_FRAME).unwrap();
 assert_eq!(response.request_id,id(8));assert_eq!(response.trace_id,id(9));response
}
async fn polling(changed:&Arc<tokio::sync::Notify>){
 // The test and state own two references; execute owns the third only while
 // waiting. Avoid relying on a sleep to establish that the poll actually began.
 tokio::time::timeout(Duration::from_millis(400),async{
  while Arc::strong_count(changed)<3{tokio::task::yield_now().await;}
 }).await.expect("poll entered execute");
}

#[tokio::test]
async fn all_three_read_only_polls_stop_promptly_on_full_disconnect_without_state_effects(){
 let(state,set_id,mailbox_id,correlation)=fixture();
 let before=state.lock().unwrap().snapshot(set_id).unwrap();
 for command in polls(&state,set_id,mailbox_id,&correlation,1000){
  let changed={let state=state.lock().unwrap();match &command{
   Command::Discover{..}=>state.sets[&set_id].changed.clone(),_=>state.entries[&mailbox_id].changed.clone(),
  }};
  let(client,task)=begin(&state,command,true).await;
  polling(&changed).await;assert!(!task.is_finished());drop(client);
  tokio::time::timeout(Duration::from_millis(400),task).await.expect("abandoned poll freed before its deadline").unwrap().unwrap();
  assert_eq!(state.lock().unwrap().snapshot(set_id).unwrap(),before);
  assert!(matches!(dispatch(&state,Command::Inspect{mailbox_id,instance_id:id(1)},true),Reply::Snapshot{closed:false,pending,acknowledged,..} if pending.len()==1&&acknowledged.is_empty()));
  assert!(matches!(dispatch(&state,Command::Observe{correlation:correlation.clone(),wait_ms:0},true),Reply::Observation{observation} if !observation.consumed&&observation.outcome.is_none()));
 }
 // New exchanges still work after observer abandonment.
 let(client,task)=begin(&state,Command::Ping,true).await;
 assert!(matches!(finish(client,task).await.reply,Reply::Accepted));
}

#[tokio::test]
async fn normal_polls_keep_their_deadline_and_correlated_reply(){
 let(state,set_id,mailbox_id,correlation)=fixture();
 for command in polls(&state,set_id,mailbox_id,&correlation,100){
  let started=tokio::time::Instant::now();let(client,task)=begin(&state,command,true).await;
  let response=finish(client,task).await;
  assert!(started.elapsed()>=Duration::from_millis(80));
  assert!(response.report_id.is_none());assert!(!matches!(response.reply,Reply::Error{..}));
 }
}

#[tokio::test]
async fn write_half_close_is_not_reply_abandonment_for_any_poll(){
 let(state,set_id,mailbox_id,correlation)=fixture();
 for command in polls(&state,set_id,mailbox_id,&correlation,100){
  let started=tokio::time::Instant::now();let(mut client,task)=begin(&state,command,true).await;
  client.shutdown().await.unwrap(); // peer still owns its read half
  let response=finish(client,task).await;
  assert!(started.elapsed()>=Duration::from_millis(80));
  assert!(response.report_id.is_none());assert!(!matches!(response.reply,Reply::Error{..}));
 }
}

#[tokio::test]
async fn half_close_then_full_close_wakes_the_disconnect_watcher(){
 let(server,mut client)=UnixStream::pair().unwrap();client.shutdown().await.unwrap();
 assert!(tokio::time::timeout(Duration::from_millis(50),observer_disconnect(&server)).await.is_err());
 let watcher=tokio::spawn(async move{observer_disconnect(&server).await});drop(client);
 tokio::time::timeout(Duration::from_millis(400),watcher).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn result_arriving_during_observation_is_delivered_not_cancelled(){
 let(state,set_id,mailbox_id,correlation)=fixture();
 let changed=state.lock().unwrap().entries[&mailbox_id].changed.clone();
 let(client,task)=begin(&state,Command::Observe{correlation:correlation.clone(),wait_ms:1000},true).await;
 polling(&changed).await;
 let outcome=LiveOutcome::Result{value:serde_json::json!({"count":3})};
 accepted(dispatch(&state,Command::Respond{correlation,outcome:outcome.clone()},false));
 assert!(matches!(finish(client,task).await.reply,Reply::Observation{observation} if observation.outcome==Some(outcome)));
 assert!(!state.lock().unwrap().snapshot(set_id).unwrap().closed);
}

#[tokio::test]
async fn disconnected_mutation_is_not_dropped_while_waiting_for_route_lock(){
 let(state,_,mailbox_id,_)=fixture();
 let route=state.lock().unwrap().entries[&mailbox_id].route.clone();
 let guard=route.clone().lock_owned().await;
 let(client,task)=begin(&state,Command::Retire{mailbox_id,instance_id:id(1)},true).await;
 tokio::time::timeout(Duration::from_millis(400),async{
  loop{
   let closed=state.lock().unwrap().entries[&mailbox_id].queue.closed;
   if closed{break;}tokio::task::yield_now().await;
  }
 }).await.unwrap();
 drop(client);tokio::time::sleep(Duration::from_millis(50)).await;
 assert!(!task.is_finished(),"accepted retirement must wait for its lock, not caller liveness");
 drop(guard);
 tokio::time::timeout(Duration::from_secs(1),task).await.unwrap().unwrap().unwrap();
 assert!(route.lock().await.closed);
}

#[tokio::test]
async fn disconnected_finish_if_empty_read_still_closes_an_empty_queue(){
 let state=Shared::default();
 let Reply::Created{mailbox_id,..}=dispatch(&state,Command::Create{instance_id:id(1),component:"counter".into(),set_id:None},true)else{panic!("mailbox")};
 let(client,task)=begin(&state,Command::Read{mailbox_id,instance_id:id(1),finish_if_empty:true},false).await;
 drop(client);task.await.unwrap().unwrap();
 assert!(state.lock().unwrap().entries[&mailbox_id].queue.closed);
}

#[test]
fn classification_cancels_only_nonzero_read_only_waits_and_keeps_all_mutations_conservative(){
 let(state,set_id,mailbox_id,correlation)=fixture();
 for command in polls(&state,set_id,mailbox_id,&correlation,1){assert!(cancellable_poll(&command));assert!(command_info(&command).1);}
 let mut immediate=polls(&state,set_id,mailbox_id,&correlation,0);
 immediate.extend([Command::Ping,Command::Describe{mailbox_id,instance_id:id(1)},Command::Inspect{mailbox_id,instance_id:id(1)},Command::Read{mailbox_id,instance_id:id(1),finish_if_empty:false}]);
 for command in immediate{assert!(!cancellable_poll(&command));assert!(command_info(&command).1);}
 let mut description=protocol::interfaces::wizard_live::description();
 description.schema["description"]=serde_json::json!("private schema sentinel");
 let mutations=vec![Command::Create{instance_id:id(1),component:"counter".into(),set_id:None},Command::CreateSet{},Command::CloseSet{set_id},Command::RemoveSet{set_id},
  Command::PublishDescription{mailbox_id,instance_id:id(1),description},
  Command::Submit{mailbox_id,instance_id:id(1),submission_id:id(2),interface:"counter-live".into(),version:1,command:serde_json::json!({"type":"peek","text":"private steering sentinel"})},
  Command::Respond{correlation:correlation.clone(),outcome:LiveOutcome::Result{value:serde_json::json!({"text":"private result sentinel"})}},
  Command::ReleaseSubmission{correlation},Command::Read{mailbox_id,instance_id:id(1),finish_if_empty:true},Command::Ack{mailbox_id,instance_id:id(1),submission_ids:vec![id(2)]},
  Command::Close{mailbox_id,instance_id:id(1)},Command::Retire{mailbox_id,instance_id:id(1)},Command::Remove{mailbox_id,instance_id:id(1)},
  Command::Route{mailbox_id,instance_id:id(1),connection:Connection{ssh_binary:"/private/ssh-sentinel".into(),destination:"private-host-sentinel".into(),config_file:"/private/config-sentinel".into()}}];
 for command in mutations{
  assert!(!cancellable_poll(&command));assert!(!command_info(&command).1);
  let(_,header)=request_transport_report(&request(command),true,"reply_delivery",Some(&io::Error::from_raw_os_error(libc::EPIPE))).unwrap();
  header.validate().unwrap();assert_eq!(header.code,"control_transport_failed");assert_eq!(header.facts["effects_uncertain"],true);
  assert_eq!(header.facts["reply_delivery"],"unconfirmed");assert!(header.settlement.is_none());
  let serialized=serde_json::to_string(&header).unwrap();
  for private in ["private steering sentinel","private result sentinel","private schema sentinel","private-host-sentinel","config-sentinel","ssh-sentinel"]{assert!(!serialized.contains(private));}
 }
}

#[test]
fn read_only_delivery_races_preserve_native_causes_and_safe_request_correlation(){
 let(state,set_id,mailbox_id,correlation)=fixture();
 for command in polls(&state,set_id,mailbox_id,&correlation,1000){
  let operation=command_info(&command).0;
  let request=request(command);
  for errno in [libc::EPIPE,libc::ECONNRESET,libc::ECONNABORTED]{
   let(_,header)=request_transport_report(&request,true,"reply_delivery",Some(&io::Error::from_raw_os_error(errno))).unwrap();
   header.validate().unwrap();assert_eq!(header.code,"observer_disconnected");
   assert_eq!(header.level,protocol::report::Level::Warning);assert_eq!(header.disposition,protocol::report::Disposition::Observation);
   assert_eq!(header.trace_id,Some(id(9)));assert_eq!(header.request_id,Some(id(8).to_string()));assert_eq!(header.operation.as_deref(),Some(operation));
   assert_eq!(header.facts["native"]["errno"],errno);assert_eq!(header.facts["effects_uncertain"],false);
   assert_eq!(header.facts["reply_delivery"],"unconfirmed");assert_eq!(header.facts["observation_cancelled"],false);
   assert_eq!(header.facts["replayed"],false);assert_eq!(header.facts["effects_scope"],"mailbox_request");
   assert!(header.outcome.is_none()&&header.settlement.is_none());
  }
  let(_,header)=request_transport_report(&request,true,"observer_wait",None).unwrap();
  header.validate().unwrap();assert_eq!(header.code,"observer_disconnected");
  assert_eq!(header.facts["disconnect_evidence"],"socket_hangup");assert!(!header.facts.contains_key("native"));
  assert_eq!(header.facts["observation_cancelled"],true);assert_eq!(header.facts["reply_attempted"],false);
  let(_,header)=request_transport_report(&request,true,"reply_delivery",Some(&io::Error::from(io::ErrorKind::TimedOut))).unwrap();
  assert_eq!(header.code,"control_transport_failed");assert_eq!(header.facts["effects_uncertain"],false);
 }
}

#[tokio::test]
async fn unknown_or_malformed_requests_are_not_treated_as_read_only_disconnects(){
 let state=Shared::default();
 for bytes in [b"{\"command\":{\"type\":\"unknown\"}}\n".as_slice(),b"private malformed payload\n".as_slice()]{
  let(server,mut client)=UnixStream::pair().unwrap();client.write_all(bytes).await.unwrap();drop(client);
  let error=connection(server,state.clone(),true,"/unused/consumer.sock".into()).await.unwrap_err();
  assert_eq!(error.kind(),io::ErrorKind::InvalidData);assert!(!error.to_string().contains("private"));
 }
 assert!(state.lock().unwrap().entries.is_empty());
}
