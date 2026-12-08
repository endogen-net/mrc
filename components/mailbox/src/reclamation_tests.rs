//! Lifecycle regressions, using the service's real dispatch/route serialization.
use super::*;
fn id(n:usize)->protocol::TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
fn request(command:Command)->Request{Request{protocol:Protocol::MrcMailbox,version:VERSION,request_id:id(8),trace_id:id(9),command}}
fn set(state:&Shared)->Reference{let Reply::CreatedSet{set_id}=dispatch(state,Command::CreateSet{},true)else{panic!("set allocation")};set_id}
fn member(state:&Shared,set_id:Reference)->Reference{let Reply::Created{mailbox_id,..}=dispatch(state,Command::Create{instance_id:id(1),component:"run".into(),set_id:Some(set_id)},true)else{panic!("member allocation")};mailbox_id}
async fn apply(state:&Shared,command:Command)->Reply{execute(state.clone(),&request(command),true,Path::new("/unused/consumer.sock")).await.0}
fn accepted(reply:Reply){assert!(matches!(reply,Reply::Accepted),"{reply:?}");}
fn rejected(reply:Reply,expected:&str){assert!(matches!(reply,Reply::Error{code,uncertain:false} if code.as_str()==expected),"{reply:?}");}

#[tokio::test]
async fn released_resources_do_not_exhaust_lifetime_or_reuse_addresses(){
 let state=Shared::default();let old_set=set(&state);let old=member(&state,old_set);
 accepted(apply(&state,Command::Retire{mailbox_id:old,instance_id:id(1)}).await);
 accepted(apply(&state,Command::Remove{mailbox_id:old,instance_id:id(1)}).await);
 accepted(dispatch(&state,Command::CloseSet{set_id:old_set},true));accepted(dispatch(&state,Command::RemoveSet{set_id:old_set},true));
 // Cross the former lifetime ceiling while holding only one live resource.
 for _ in 0..65_537 {
  let set_id=set(&state);let mailbox_id=member(&state,set_id);assert_ne!(mailbox_id,old);assert_ne!(set_id,old_set);
  accepted(apply(&state,Command::Retire{mailbox_id,instance_id:id(1)}).await);
  accepted(apply(&state,Command::Remove{mailbox_id,instance_id:id(1)}).await);
  accepted(dispatch(&state,Command::CloseSet{set_id},true));accepted(dispatch(&state,Command::RemoveSet{set_id},true));
 }
 let new_set=set(&state);let new=member(&state,new_set);
 rejected(dispatch(&state,Command::Read{mailbox_id:old,instance_id:id(1),finish_if_empty:false},false),"not_found");
 rejected(apply(&state,Command::Discover{set_id:old_set,after:Some(DiscoveryCursor{set_id:old_set,revision:0}),wait_ms:0}).await,"not_found");
 assert!(matches!(dispatch(&state,Command::Inspect{mailbox_id:new,instance_id:id(1)},true),Reply::Snapshot{closed:false,pending,..} if pending.is_empty()));
 let state=state.lock().unwrap();assert_eq!(state.entries.len(),1);assert_eq!(state.sets.len(),1);
}

#[tokio::test]
async fn release_requires_closed_delivery_retired_routes_and_empty_closed_set(){
 let state=Shared::default();let set_id=set(&state);let mailbox_id=member(&state,set_id);
 rejected(apply(&state,Command::Remove{mailbox_id,instance_id:id(1)}).await,"conflict");
 rejected(dispatch(&state,Command::RemoveSet{set_id},true),"conflict");
 accepted(dispatch(&state,Command::Close{mailbox_id,instance_id:id(1)},false));
 rejected(apply(&state,Command::Remove{mailbox_id,instance_id:id(1)}).await,"conflict");
 accepted(dispatch(&state,Command::CloseSet{set_id},true));
 rejected(dispatch(&state,Command::RemoveSet{set_id},true),"conflict");
 accepted(apply(&state,Command::Retire{mailbox_id,instance_id:id(1)}).await);
 accepted(apply(&state,Command::Remove{mailbox_id,instance_id:id(1)}).await);
 accepted(dispatch(&state,Command::RemoveSet{set_id},true));
 rejected(apply(&state,Command::Remove{mailbox_id,instance_id:id(1)}).await,"not_found");
}

#[tokio::test]
async fn failed_cleanup_retains_entry_and_cannot_be_erased_by_release(){
 let state=Shared::default();let set_id=set(&state);let mailbox_id=member(&state,set_id);
 let route=state.lock().unwrap().entries[&mailbox_id].route.clone();
 {let mut route=route.lock().await;route.closed=true;route.cleanup_error=Some(Arc::new(io::Error::from_raw_os_error(libc::EACCES)));}
 let retired=apply(&state,Command::Retire{mailbox_id,instance_id:id(1)}).await;
 assert!(matches!(retired,Reply::Error{uncertain:true,..}));
 let removed=apply(&state,Command::Remove{mailbox_id,instance_id:id(1)}).await;
 assert!(matches!(removed,Reply::Error{uncertain:true,..}));
 assert!(state.lock().unwrap().entries.contains_key(&mailbox_id));
}

#[tokio::test]
async fn discovery_waiter_handles_set_release_without_panic_or_retarget(){
 let state=Shared::default();let set_id=set(&state);
 let snapshot=state.lock().unwrap().snapshot(set_id).unwrap();let waiting=state.clone();
 let observer=tokio::spawn(async move{apply(&waiting,Command::Discover{set_id,after:Some(snapshot.cursor),wait_ms:1000}).await});
 tokio::task::yield_now().await;
 accepted(dispatch(&state,Command::CloseSet{set_id},true));
 accepted(dispatch(&state,Command::RemoveSet{set_id},true));
 rejected(observer.await.unwrap(),"not_found");assert_ne!(set(&state),set_id);
}

#[test]
fn allocation_exhaustion_rejects_without_wrapping_and_restart_changes_incarnation(){
 let first=Shared::default();let previous=member(&first,set(&first));
 let replacement=Shared::default();let new=member(&replacement,set(&replacement));assert_ne!(previous.service_id,new.service_id);
 rejected(dispatch(&replacement,Command::Inspect{mailbox_id:previous,instance_id:id(1)},true),"not_found");
 let mut state=State::default();
 state.allocated=u64::MAX-1;let last=state.allocate().unwrap();assert_eq!(last.allocation.get(),u64::MAX);
 assert_eq!(state.allocate(),Err("response_limit"));assert_eq!(state.allocated,u64::MAX);
}
