use super::*;
use super::tests::{state,request,trace,session};
use protocol::interfaces::mailbox as m;
fn invoke(n:u8,gate:&Path)->Invocation{
 Invocation{reporting_component:None,retention:Default::default(),endpoint:protocol::interfaces::invocation::Endpoint{client:None,ssh:None,discovery:None,command:"/bin/sh".into(),args:vec!["-c".into(),format!("cat >/dev/null; while [ ! -f '{}' ]; do sleep 0.01; done",gate.display())]},cwd:None,
 payload:serde_json::json!({"protocol":"mrc-component","version":1,"trace_id":trace(n),"operation":"test","input":{},"config":{}})}
}
async fn until(mut predicate:impl FnMut()->bool){tokio::time::timeout(std::time::Duration::from_secs(3),async{while !predicate(){tokio::time::sleep(std::time::Duration::from_millis(5)).await;}}).await.unwrap();}
#[tokio::test]
async fn completed_cache_eviction_releases_members_then_discovery_set(){
 let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);let gate=dir.path().join("release");
 assert!(matches!(dispatch(&shared,request(1,Command::Submit{invocation:invoke(1,&gate),session_id:Some(session.clone()),mailbox:true,required_registrations:vec![]})),Reply::Submitted{..}));
 until(||shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.is_some()).await;
 let old=shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.as_ref().unwrap().clone();
 let owner=shared.lock().unwrap().mailboxes.owner.clone();std::fs::write(&gate,"").unwrap();
 until(||matches!(shared.lock().unwrap().activities[&trace(1).to_string()].info.mailbox_retirement,Some(MailboxRetirement::Retired))).await;
 // Exercise actual eviction without launching a cacheful of work.
 {let mut state=shared.lock().unwrap();while state.completed.len()<MAX_COMPLETED{let n=state.completed.len();state.completed.push_back(format!("fixture-absent-{n}"));}}
 assert!(matches!(dispatch(&shared,request(2,Command::Submit{invocation:invoke(2,&gate),session_id:Some(session),mailbox:false,required_registrations:vec![]})),Reply::Submitted{..}));
 until(||matches!(owner.command(trace(9),m::Command::Discover{set_id:old.set_id,after:None,wait_ms:0}).unwrap(),m::Reply::Error{code,..} if code.as_str()=="not_found")).await;
 assert!(matches!(owner.command(trace(9),m::Command::Inspect{mailbox_id:old.mailbox_id,instance_id:trace(1)}).unwrap(),m::Reply::Error{code,..} if code.as_str()=="not_found"));
}

#[tokio::test]
async fn live_sources_are_session_scoped_and_relay_all_exact_members(){
 let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);let gate=dir.path().join("release");
 dispatch(&shared,request(1,Command::Submit{invocation:invoke(1,&gate),session_id:Some(session.clone()),mailbox:true,required_registrations:vec![]}));
 until(||shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.is_some()).await;
 let Reply::LiveSources{sources,..}=dispatch(&shared,request(9,Command::LiveSources{session_id:session.clone()}))else{panic!("sources")};
 assert_eq!(sources.len(),1);let set_id=sources[0].set_id;
 let Reply::Activity{activity,..}=dispatch(&shared,request(9,Command::Inspect{invocation_id:trace(1)}))else{panic!("inspect")};
 assert_eq!(activity.live_source,Some(sources[0].clone()));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveSources{session_id:"unrelated".into()})),Reply::LiveSources{sources,..} if sources.is_empty()));
 let owner=shared.lock().unwrap().mailboxes.owner.clone();
 let m1=shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.as_ref().unwrap().mailbox_id;
 let m::Reply::Created{mailbox_id:m2,..}=owner.command(trace(1),m::Command::Create{instance_id:trace(2),component:"fixture".into(),set_id:Some(set_id)}).unwrap()else{panic!("allocation")};
 for (id,mailbox_id) in [(trace(1),m1),(trace(2),m2)]{
  assert!(matches!(owner.command(id,m::Command::PublishDescription{mailbox_id,instance_id:id,description:m::LiveDescription{
   response:Some(serde_json::json!({"x-mrc-operation-results":{"owner_operation":{"type":"integer"}}})),max_response_bytes:Some(1024),
   component:"fixture".into(),interface:"test".into(),version:1,schema:serde_json::json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"owner_reply","properties":{"type":{"const":"owner_operation"}},"required":["type"]})}}).unwrap(),m::Reply::Accepted));
 }
 let Reply::LiveDiscovery{snapshot}=dispatch(&shared,request(9,Command::LiveDiscover{set_id,after:None,wait_ms:0}))else{panic!("snapshot")};
 assert_eq!(snapshot.active().count(),2);
 assert!(matches!(dispatch(&shared,request(9,Command::LiveSubmit{mailbox_id:m2,interface:"test".into(),version:1,set_id,instance_id:trace(2),submission_id:trace(8),command:serde_json::json!({"type":"owner_operation"})})),Reply::Accepted{}));
 assert!(matches!(owner.command(trace(2),m::Command::Inspect{mailbox_id:m2,instance_id:trace(2)}).unwrap(),m::Reply::Snapshot{pending,..} if pending.len()==1));
 let correlation=m::LiveCorrelation{mailbox_id:m2,instance_id:trace(2),submission_id:trace(8),interface:"test".into(),version:1,operation:"owner_operation".into()};
 assert!(matches!(dispatch(&shared,request(9,Command::LiveObserve{set_id:Some(set_id),correlation:correlation.clone(),wait_ms:0})),Reply::LiveObservation{observation} if !observation.consumed&&observation.outcome.is_none()));
 let consumer=mrc_mailbox::client::Client{socket:shared.lock().unwrap().mailboxes.consumer.clone()};
 assert!(matches!(consumer.command(trace(9),m::Command::Respond{correlation:correlation.clone(),outcome:m::LiveOutcome::Result{value:serde_json::json!(42)}}).unwrap(),m::Reply::Accepted));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveObserve{set_id:Some(set_id),correlation:correlation.clone(),wait_ms:0})),Reply::LiveObservation{observation} if observation.consumed&&matches!(observation.outcome,Some(m::LiveOutcome::Result{ref value}) if *value==42)));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveSubmit{mailbox_id:m2,interface:"test".into(),version:1,set_id,instance_id:trace(3),submission_id:trace(7),command:serde_json::json!({"type":"owner_operation"})})),Reply::Error{code,uncertain:false} if code.as_str()=="not_found"));
 // A bounded discovery wait must not hold Host's state mutex.
 let observing=shared.clone();let cursor=snapshot.cursor;
 let observer=tokio::task::spawn_blocking(move||dispatch(&observing,request(9,Command::LiveDiscover{set_id,after:Some(cursor),wait_ms:200})));
 let started=std::time::Instant::now();assert!(matches!(dispatch(&shared,request(9,Command::Status{})),Reply::Status{..}));assert!(started.elapsed()<std::time::Duration::from_millis(100));
 assert!(matches!(observer.await.unwrap(),Reply::LiveDiscovery{..}));
 std::fs::write(gate,"").unwrap();
 until(||matches!(shared.lock().unwrap().activities[&trace(1).to_string()].info.mailbox_retirement,Some(MailboxRetirement::Retired))).await;
 assert!(matches!(dispatch(&shared,request(9,Command::LiveSources{session_id:session})),Reply::LiveSources{sources,..} if sources.is_empty()));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveDiscover{set_id,after:None,wait_ms:0})),Reply::LiveDiscovery{snapshot} if snapshot.closed&&snapshot.active().count()==0));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveObserve{set_id:Some(set_id),correlation:correlation.clone(),wait_ms:0})),Reply::LiveObservation{observation} if observation.closed&&observation.outcome.is_some()));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveReleaseSubmission{set_id:Some(m::Reference{service_id:trace(7),allocation:1.try_into().unwrap()}),correlation:correlation.clone()})),Reply::Error{..}));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveReleaseSubmission{set_id:Some(set_id),correlation:correlation.clone()})),Reply::Accepted{}));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveObserve{set_id:Some(set_id),correlation,wait_ms:0})),Reply::Error{code,..} if code.as_str()=="not_found"));
 assert!(matches!(dispatch(&shared,request(9,Command::LiveSubmit{mailbox_id:m2,interface:"test".into(),version:1,set_id,instance_id:trace(2),submission_id:trace(6),command:serde_json::json!({"type":"owner_operation"})})),Reply::Error{..}));
}
