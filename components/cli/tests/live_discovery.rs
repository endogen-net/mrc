fn reference(n:u64)->protocol::interfaces::mailbox::Reference{protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:n.try_into().unwrap()}}
use mrc_cli::{command_frontend::{Catalogue,Resolution},live_discovery::{Source,watch_host}};
use protocol::{TraceId, interfaces::mailbox as m};
use mrc_wire_host::host as h;
use mrc_wire_session::run;
use std::sync::{Arc,Mutex};
use tokio::{io::{AsyncBufReadExt,AsyncWriteExt,BufReader},net::UnixListener};
fn id(n:u8)->TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
fn snapshot(set:u8,instance:u8,component:&str)->m::DiscoverySnapshot{
 let mut description=run::live_description();description.component=component.into();
 m::DiscoverySnapshot{cursor:m::DiscoveryCursor{set_id:reference(set.into()),revision:1},closed:false,members:vec![m::DiscoveryMember{mailbox_id:reference(u64::from(instance)+100),instance_id:id(instance),component:component.into(),closed:false,description:Some(description)}]}
}
#[tokio::test]
async fn standalone_source_replaces_catalogue_without_host_or_profiles(){
 let dir=tempfile::tempdir().unwrap();let path=dir.path().join("mailbox");let listener=UnixListener::bind(&path).unwrap();
 let advertised=snapshot(1,10,"run");let served=advertised.clone();
 let server=tokio::spawn(async move{
  let (stream,_)=listener.accept().await.unwrap();let(mut read,mut write)=stream.into_split();let mut bytes=Vec::new();BufReader::new(&mut read).read_until(b'\n',&mut bytes).await.unwrap();
  let request:m::Request=protocol::codec::decode(&bytes,m::MAX_FRAME).unwrap();assert!(matches!(request.command,m::Command::Discover{set_id,..} if set_id==reference(1)));
  let response=m::Response{protocol:m::Protocol::MrcMailbox,version:m::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id:None,reply:m::Reply::Discovery{snapshot:served}};
  let mut bytes=protocol::codec::encode(&response,m::MAX_FRAME).unwrap();bytes.push(b'\n');write.write_all(&bytes).await.unwrap();
 });
 let source=Source::Mailbox{socket:path,set_id:reference(1)};let observed=source.snapshot(None,0).await.unwrap();server.await.unwrap();assert_eq!(observed,advertised);
 let mut catalogue=Catalogue::default();catalogue.replace_live(source.bindings(&observed).unwrap()).unwrap();
 assert!(matches!(catalogue.resolve("/live run steering {\"text\":\"x\"}"),Some(Resolution::Invoke(_))));
 let mut multiple=observed.clone();let mut second=multiple.members[0].clone();second.instance_id=id(11);second.mailbox_id=reference(2);multiple.members.push(second);
 catalogue.replace_live(source.bindings(&multiple).unwrap()).unwrap();assert!(matches!(catalogue.resolve("/live run steering {\"text\":\"x\"}"),Some(Resolution::Display(text)) if text.contains("Ambiguous")));
 let mut other=snapshot(1,12,"other");other.cursor.revision=2;
 catalogue.replace_live(source.bindings(&other).unwrap()).unwrap();assert!(!catalogue.completions().contains_key("/live run"));assert!(catalogue.completions().contains_key("/live other"));
 other.closed=true;catalogue.replace_live(source.bindings(&other).unwrap()).unwrap();assert!(catalogue.completions().is_empty());
 assert!(source.bindings(&snapshot(2,12,"run")).is_err());
}
#[tokio::test]
async fn captured_command_keeps_original_set_and_instance_after_replacement(){
 let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("host");let listener=UnixListener::bind(&socket).unwrap();
 let old=Source::Host{socket:socket.clone(),set_id:reference(1)};let new=Source::Host{socket:socket.clone(),set_id:reference(2)};let mut catalogue=Catalogue::default();
 catalogue.replace_live(old.bindings(&snapshot(1,10,"run")).unwrap()).unwrap();
 let Some(Resolution::Invoke(captured))=catalogue.resolve("/live run steering {\"text\":\"old target\"}")else{panic!("invocation")};
 catalogue.replace_live(new.bindings(&snapshot(2,20,"run")).unwrap()).unwrap();
 let server=tokio::spawn(async move{
  let(stream,_)=listener.accept().await.unwrap();let(mut read,mut write)=stream.into_split();let mut bytes=Vec::new();BufReader::new(&mut read).read_until(b'\n',&mut bytes).await.unwrap();let request:h::Request=protocol::codec::decode(&bytes,h::MAX_REQUEST).unwrap();
  assert!(matches!(request.command,h::Command::LiveSubmit{set_id,instance_id,..} if set_id==reference(1)&&instance_id==id(10)));
  let response=h::Response{protocol:h::HostProtocol::MrcHost,version:h::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id:Some(id(99).to_string()),reply:h::Reply::Error{code:"not_found".parse().unwrap(),uncertain:false}};
  let mut bytes=protocol::codec::encode(&response,h::MAX_RESPONSE).unwrap();bytes.push(b'\n');write.write_all(&bytes).await.unwrap();
  assert!(tokio::time::timeout(std::time::Duration::from_millis(40),listener.accept()).await.is_err(),"unexpected fallback or replay");
 });
 assert!(captured.execute().await.contains("not_found"));server.await.unwrap();
}
#[test]
fn live_inventory_tracks_instance_replacement_and_removal(){
 let source=Source::Mailbox{socket:"/not-used".into(),set_id:reference(1)};
 let mut catalogue=mrc_cli::command_frontend::Catalogue::default();
 for instance in [10,11] {
  catalogue.replace_live(source.bindings(&snapshot(1,instance,"run")).unwrap()).unwrap();
  let text=catalogue.help("live");
  assert!(text.contains("/live run") && text.contains("steering") && text.contains(&id(instance).to_string()));
 }
 assert!(!catalogue.help("live").contains(&id(10).to_string()));
 catalogue.replace_live(Vec::new()).unwrap();
 assert!(catalogue.help("live").contains("No live commands"));
}

#[derive(Default)]struct State{sources:Vec<m::DiscoverySnapshot>,fail:bool,bad:Option<m::Reference>}
async fn next(watch:&mut mrc_cli::live_discovery::Watch)->mrc_cli::live_discovery::Update{
 tokio::time::timeout(std::time::Duration::from_secs(3),watch.events.recv()).await.unwrap().unwrap().unwrap()
}
#[tokio::test]
async fn runtime_observer_tracks_start_late_attach_loss_recovery_and_successor(){
 let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("host");let listener=UnixListener::bind(&socket).unwrap();let state=Arc::new(Mutex::new(State::default()));let served=state.clone();
 let server=tokio::spawn(async move{loop{
  let(stream,_)=listener.accept().await.unwrap();let state=served.clone();tokio::spawn(async move{
   let(mut read,mut write)=stream.into_split();let mut bytes=Vec::new();BufReader::new(&mut read).read_until(b'\n',&mut bytes).await.unwrap();let request:h::Request=protocol::codec::decode(&bytes,h::MAX_REQUEST).unwrap();
   let reply={let state=state.lock().unwrap();if state.fail{h::Reply::Error{code:"session_failed".parse().unwrap(),uncertain:false}}else{match &request.command{
    h::Command::LiveSources{session_id}=>h::Reply::LiveSources{session_id:session_id.clone(),sources:state.sources.iter().map(|s|h::LiveSource{set_id:s.cursor.set_id,invocation_id:s.members[0].instance_id}).collect()},
    h::Command::LiveDiscover{set_id,..}=>if state.bad==Some(*set_id){h::Reply::Error{code:"input_invalid".parse().unwrap(),uncertain:false}}else{match state.sources.iter().find(|s|s.cursor.set_id==*set_id){Some(s)=>h::Reply::LiveDiscovery{snapshot:s.clone()},None=>h::Reply::Error{code:"not_found".parse().unwrap(),uncertain:false}}},
    _=>panic!("observer issued non-discovery operation"),
   }}};
   let report_id=matches!(reply,h::Reply::Error{..}).then(||id(99).to_string());let response=h::Response{protocol:h::HostProtocol::MrcHost,version:h::VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id,reply};let mut bytes=protocol::codec::encode(&response,h::MAX_RESPONSE).unwrap();bytes.push(b'\n');write.write_all(&bytes).await.unwrap();
  });
 }});
 let mut watch=watch_host(&socket,"session".into());assert!(next(&mut watch).await.bindings.is_empty());
 state.lock().unwrap().sources=vec![snapshot(1,10,"run"),snapshot(2,20,"other")];let update=next(&mut watch).await;assert_eq!(update.bindings.len(),2);
 let mut late=watch_host(&socket,"session".into());assert_eq!(next(&mut late).await.bindings.len(),2);drop(late);
 state.lock().unwrap().bad=Some(reference(1));let partial=next(&mut watch).await;assert_eq!(partial.bindings.len(),1);assert_eq!(partial.bindings[0].instance_id(),id(20));assert_eq!(partial.unavailable.len(),1);
 state.lock().unwrap().bad=None;assert_eq!(next(&mut watch).await.bindings.len(),2);
 state.lock().unwrap().fail=true;assert!(tokio::time::timeout(std::time::Duration::from_secs(3),watch.events.recv()).await.unwrap().unwrap().is_err());
 state.lock().unwrap().fail=false;assert_eq!(next(&mut watch).await.bindings.len(),2);
 // A new runtime supplies a new set; the old instance cannot be selected by replacement.
 state.lock().unwrap().sources=vec![snapshot(3,30,"new")];let update=next(&mut watch).await;assert_eq!(update.bindings.len(),1);assert_eq!(update.bindings[0].instance_id(),id(30));
 state.lock().unwrap().sources.clear();assert!(next(&mut watch).await.bindings.is_empty());
 drop(watch);server.abort();
}
