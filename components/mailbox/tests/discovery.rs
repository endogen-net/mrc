use mrc_mailbox::client::{Client,Process};
use protocol::{TraceId, interfaces::mailbox::*};
use serde_json::json;
fn id(n:usize)->TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
fn call(c:&Client,command:Command)->Reply{c.command(id(999),command).unwrap()}
fn accepted(r:Reply){assert!(matches!(r,Reply::Accepted),"{r:?}");}
fn rejected(r:Reply,expected:&str){assert!(matches!(r,Reply::Error{code,uncertain:false} if code.as_str()==expected));}
fn process()->Process{Process::start(std::path::Path::new(env!("CARGO_BIN_EXE_mrc-mailbox"))).unwrap()}
fn set(c:&Client)->Reference{let Reply::CreatedSet{set_id}=call(c,Command::CreateSet{})else{panic!("set allocation")};set_id}
fn member(c:&Client,set:Reference,n:usize)->Reference{let Reply::Created{mailbox_id,..}=call(c,Command::Create{instance_id:id(n),component:"run".into(),set_id:Some(set)})else{panic!("member allocation")};mailbox_id}
fn description()->LiveDescription{LiveDescription{response:None,max_response_bytes:None,component:"run".into(),interface:"control".into(),version:1,schema:json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","properties":{"type":{"const":"x"}},"required":["type"]})}}
fn publish(c:&Client,mailbox_id:Reference,n:usize){accepted(call(c,Command::PublishDescription{mailbox_id,instance_id:id(n),description:description()}));}
fn snapshot(c:&Client,set:Reference,after:Option<DiscoveryCursor>,wait_ms:u16)->DiscoverySnapshot{
 let Reply::Discovery{snapshot}=call(c,Command::Discover{set_id:set,after,wait_ms})else{panic!("snapshot")};snapshot
}
#[test]
fn scoped_readiness_replacement_and_retirement_are_authoritative(){
 let mut p=process();let c=&p.owner;let s1=set(c);let s2=set(c);
 let empty=snapshot(c,s1,None,0);assert_eq!(empty.cursor.revision,0);assert!(empty.members.is_empty());
 let m10=member(c,s1,10);let m20=member(c,s2,20);
 let pending=snapshot(c,s1,None,0);assert_eq!(pending.members.len(),1);assert_eq!(pending.active().count(),0);
 rejected(call(c,Command::Submit{mailbox_id:m10,interface:"control".into(),version:1,instance_id:id(10),submission_id:id(100),command:json!({"type":"x"})}),"conflict");
 publish(c,m10,10);publish(c,m20,20);
 let ready=snapshot(c,s1,None,0);assert!(ready.cursor.revision>pending.cursor.revision);assert_eq!(ready.active().count(),1);
 assert_eq!(ready.active().next().unwrap().instance_id,id(10));
 // Reattachment uses a complete current snapshot, without startup announcements.
 assert_eq!(snapshot(c,s1,None,0),ready);
 let m11=member(c,s1,11);publish(c,m11,11);assert_eq!(snapshot(c,s1,None,0).active().count(),2);
 accepted(call(c,Command::Close{mailbox_id:m10,instance_id:id(10)}));
 let closed=snapshot(c,s1,None,0);assert!(closed.cursor.revision>ready.cursor.revision);assert_eq!(closed.active().count(),1);
 rejected(call(c,Command::PublishDescription{mailbox_id:m10,instance_id:id(10),description:description()}),"conflict");
 accepted(call(c,Command::Retire{mailbox_id:m10,instance_id:id(10)}));
 accepted(call(c,Command::Remove{mailbox_id:m10,instance_id:id(10)}));assert_eq!(snapshot(c,s1,None,0).members.len(),1);
 let replacement=member(c,s2,10);assert_ne!(replacement,m10);
 rejected(call(c,Command::Read{mailbox_id:m10,instance_id:id(10),finish_if_empty:false}),"not_found");
 accepted(call(c,Command::Submit{mailbox_id:m11,interface:"control".into(),version:1,instance_id:id(11),submission_id:id(101),command:json!({"type":"x"})}));
 accepted(call(c,Command::CloseSet{set_id:s1}));
 let retired=snapshot(c,s1,None,0);assert!(retired.closed);assert_eq!(retired.active().count(),0);
 // Closing discovery is not process cancellation or proof of non-delivery.
 assert!(matches!(call(c,Command::Read{mailbox_id:m11,instance_id:id(11),finish_if_empty:false}),Reply::Snapshot{closed:false,pending,..} if pending.len()==1));
 rejected(call(c,Command::Submit{mailbox_id:m11,interface:"control".into(),version:1,instance_id:id(11),submission_id:id(102),command:json!({"type":"x"})}),"session_failed");
 rejected(call(c,Command::Create{instance_id:id(12),component:"run".into(),set_id:Some(s1)}),"conflict");
 assert_ne!(set(c),s1);
 assert_eq!(snapshot(c,s2,None,0).active().count(),1);
 p.stop().unwrap();
}
#[test]
fn bounded_waits_wake_and_cursors_cannot_cross_sets_or_go_forward(){
 let mut p=process();let s1=set(&p.owner);let s2=set(&p.owner);let m10=member(&p.owner,s1,10);
 let before=snapshot(&p.owner,s1,None,0);let c=p.owner.clone();let cursor=before.cursor.clone();
 let observer=std::thread::spawn(move||snapshot(&c,s1,Some(cursor),1000));
 publish(&p.owner,m10,10);
 let after=observer.join().unwrap();assert!(after.cursor.revision>before.cursor.revision);assert_eq!(after.active().count(),1);
 let started=std::time::Instant::now();assert_eq!(snapshot(&p.owner,s1,Some(after.cursor.clone()),40),after);
 assert!(started.elapsed()>=std::time::Duration::from_millis(30));assert!(started.elapsed()<std::time::Duration::from_secs(2));
 rejected(call(&p.owner,Command::Discover{set_id:s1,after:Some(DiscoveryCursor{set_id:s1,revision:100}),wait_ms:0}),"conflict");
 // Invalid cursors and wait bounds fail locally before transmission.
 assert!(p.owner.command(id(999),Command::Discover{set_id:s1,after:Some(DiscoveryCursor{set_id:s2,revision:0}),wait_ms:0}).is_err());
 assert!(p.owner.command(id(999),Command::Discover{set_id:s1,after:None,wait_ms:1001}).is_err());
 let consumer=Client{socket:p.consumer.clone()};
 rejected(call(&consumer,Command::Discover{set_id:s1,after:None,wait_ms:0}),"input_invalid");
 p.stop().unwrap();
}
#[test]
fn aggregate_members_and_description_bytes_reject_without_partial_publication(){
 let mut p=process();let s1=set(&p.owner);let s2=set(&p.owner);
 for n in 0..MAX_DISCOVERY_MEMBERS {member(&p.owner,s1,100+n);}
 let before=snapshot(&p.owner,s1,None,0);
 rejected(call(&p.owner,Command::Create{instance_id:id(999),component:"run".into(),set_id:Some(s1)}),"response_limit");
 assert_eq!(snapshot(&p.owner,s1,None,0),before);
 let mut d=description();d.schema=json!({"type":"object","description":"x".repeat(63000)});
 for n in 0..16 {let m=member(&p.owner,s2,200+n);accepted(call(&p.owner,Command::PublishDescription{mailbox_id:m,instance_id:id(200+n),description:d.clone()}));}
 let m216=member(&p.owner,s2,216);let before=snapshot(&p.owner,s2,None,0);
 rejected(call(&p.owner,Command::PublishDescription{mailbox_id:m216,instance_id:id(216),description:d}),"response_limit");
 assert_eq!(snapshot(&p.owner,s2,None,0),before);assert_eq!(before.active().count(),16);
 p.stop().unwrap();
}
#[test]
fn service_restart_does_not_restore_or_retarget_old_source(){
 let mut p=process();let s1=set(&p.owner);let m10=member(&p.owner,s1,10);publish(&p.owner,m10,10);let old=snapshot(&p.owner,s1,None,0).cursor;
 p.stop().unwrap();let mut p=process();let s2=set(&p.owner);let m20=member(&p.owner,s2,20);publish(&p.owner,m20,20);
 rejected(call(&p.owner,Command::Discover{set_id:old.set_id,after:Some(old),wait_ms:0}),"not_found");
 assert_eq!(snapshot(&p.owner,s2,None,0).active().next().unwrap().instance_id,id(20));p.stop().unwrap();
}
