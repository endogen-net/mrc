//! Public executable/socket checks. No Host, Goal, State, Submit or model needed.
use mrc_mailbox::client::{Client,Process};
use protocol::{TraceId, interfaces::mailbox::*};
fn id(n:usize)->TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
fn start()->Process{Process::start(std::path::Path::new(env!("CARGO_BIN_EXE_mrc-mailbox"))).unwrap()}
fn call(client:&Client,command:Command)->Reply{client.command(id(1),command).unwrap()}
fn accepted(reply:Reply){assert!(matches!(reply,Reply::Accepted));}
fn rejected(reply:Reply,expected:&str){assert!(matches!(reply,Reply::Error{code,uncertain:false} if code.as_str()==expected));}
fn create(client:&Client,n:usize)->Reference{
 let Reply::Created{mailbox_id,..}=call(client,Command::Create{instance_id:id(n),component:"test".into(),set_id:None})else{panic!("allocation")};
 accepted(call(client,Command::PublishDescription{mailbox_id,instance_id:id(n),description:description()}));
 mailbox_id
}
fn description()->LiveDescription{LiveDescription{response:None,max_response_bytes:None,component:"test".into(),interface:"test".into(),version:1,schema:serde_json::json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","properties":{"type":{"const":"opaque"}},"required":["type"]})}}

#[test]
fn multiple_instances_payload_ownership_roles_and_acknowledgement(){
 let mut process=start();let owner=process.owner.clone();let consumer=Client{socket:process.consumer.clone()};
 let m1=create(&owner,1);let m2=create(&owner,2);
 let payload=serde_json::json!({"type":"opaque","operation":"unknown-to-mailbox","argument":"kept exactly"});
 accepted(call(&owner,Command::Submit{mailbox_id:m1,interface:"test".into(),version:1,instance_id:id(1),submission_id:id(10),command:payload.clone()}));
 accepted(call(&owner,Command::Submit{mailbox_id:m1,interface:"test".into(),version:1,instance_id:id(1),submission_id:id(10),command:payload.clone()}));
 rejected(call(&owner,Command::Submit{mailbox_id:m1,interface:"test".into(),version:1,instance_id:id(1),submission_id:id(10),command:serde_json::json!({"different":true})}),"input_invalid");
 rejected(call(&consumer,Command::Create{instance_id:id(3),component:"test".into(),set_id:None}),"input_invalid");
 rejected(call(&consumer,Command::Submit{mailbox_id:m2,interface:"test".into(),version:1,instance_id:id(2),submission_id:id(10),command:payload.clone()}),"input_invalid");
 let Reply::Snapshot{pending,closed,..}=call(&consumer,Command::Read{mailbox_id:m1,instance_id:id(1),finish_if_empty:true})else{panic!()};
 assert!(!closed);assert_eq!(pending,vec![Message{submission_id:id(10),command:payload.clone()}]);
 let Reply::Snapshot{pending,..}=call(&consumer,Command::Read{mailbox_id:m2,instance_id:id(2),finish_if_empty:false})else{panic!()};assert!(pending.is_empty());
 rejected(call(&consumer,Command::Ack{mailbox_id:m1,instance_id:id(1),submission_ids:vec![id(10),id(11)]}),"input_invalid");
 let Reply::Snapshot{pending,acknowledged,..}=call(&owner,Command::Inspect{mailbox_id:m1,instance_id:id(1)})else{panic!()};assert_eq!(pending.len(),1);assert!(acknowledged.is_empty());
 accepted(call(&consumer,Command::Ack{mailbox_id:m1,instance_id:id(1),submission_ids:vec![id(10)]}));
 accepted(call(&consumer,Command::Ack{mailbox_id:m1,instance_id:id(1),submission_ids:vec![id(10)]}));
 let Reply::Snapshot{closed,acknowledged,..}=call(&consumer,Command::Read{mailbox_id:m1,instance_id:id(1),finish_if_empty:true})else{panic!()};assert!(closed);assert_eq!(acknowledged,vec![id(10)]);
 rejected(call(&owner,Command::Submit{mailbox_id:m1,interface:"test".into(),version:1,instance_id:id(1),submission_id:id(11),command:payload}),"session_failed");
 rejected(call(&owner,Command::Create{instance_id:id(1),component:"test".into(),set_id:None}),"conflict");
 accepted(call(&owner,Command::Retire{mailbox_id:m1,instance_id:id(1)}));
 accepted(call(&owner,Command::Remove{mailbox_id:m1,instance_id:id(1)}));
 let replacement=create(&owner,1);assert_ne!(replacement,m1);
 rejected(call(&consumer,Command::Read{mailbox_id:m1,instance_id:id(1),finish_if_empty:false}),"not_found");
 let socket=owner.socket.clone();let consumer_socket=consumer.socket.clone();process.stop().unwrap();assert!(!socket.exists());assert!(!consumer_socket.exists());
}

#[test]
fn bounds_include_acknowledged_messages_and_observation_does_not_consume(){
 let mut process=start();let owner=&process.owner;let m1=create(owner,1);
 for n in 0..MAX_MESSAGES{accepted(call(owner,Command::Submit{mailbox_id:m1,interface:"test".into(),version:1,instance_id:id(1),submission_id:id(10+n),command:serde_json::json!({"type":"opaque","n":n})}));}
 let consumer=Client{socket:process.consumer.clone()};let ids=(0..MAX_MESSAGES).map(|n|id(10+n)).collect::<Vec<_>>();
 let Reply::Snapshot{pending,..}=call(owner,Command::Inspect{mailbox_id:m1,instance_id:id(1)})else{panic!()};assert_eq!(pending.len(),MAX_MESSAGES);
 accepted(call(&consumer,Command::Ack{mailbox_id:m1,instance_id:id(1),submission_ids:ids}));
 rejected(call(owner,Command::Submit{mailbox_id:m1,interface:"test".into(),version:1,instance_id:id(1),submission_id:id(100),command:serde_json::json!({"type":"opaque","more":true})}),"response_limit");
 process.stop().unwrap();
}

#[test]
fn consumption_observation_wakes_without_changing_command_state(){
 let mut process=start();let m1=create(&process.owner,1);
 accepted(call(&process.owner,Command::Submit{mailbox_id:m1,interface:"test".into(),version:1,instance_id:id(1),submission_id:id(10),command:serde_json::json!({"type":"opaque","test":true})}));
 let owner=process.owner.clone();let watching=std::thread::spawn(move||call(&owner,Command::AwaitConsumption{mailbox_id:m1,instance_id:id(1),submission_id:id(10),wait_ms:1000}));
 let consumer=Client{socket:process.consumer.clone()};accepted(call(&consumer,Command::Ack{mailbox_id:m1,instance_id:id(1),submission_ids:vec![id(10)]}));
 let Reply::Snapshot{pending,acknowledged,..}=watching.join().unwrap()else{panic!()};assert!(pending.is_empty());assert_eq!(acknowledged,vec![id(10)]);
 process.stop().unwrap();
}

#[test]
fn completion_and_submit_are_atomic_and_closed_instances_never_reopen(){
 let mut process=start();
 for n in 1..20{
  let m=create(&process.owner,n);let owner=process.owner.clone();let consumer=Client{socket:process.consumer.clone()};
  let gate=std::sync::Arc::new(std::sync::Barrier::new(2));let other=gate.clone();
  let submitted=std::thread::spawn(move||{other.wait();call(&owner,Command::Submit{mailbox_id:m,interface:"test".into(),version:1,instance_id:id(n),submission_id:id(100+n),command:serde_json::json!({"type":"opaque","race":n})})});
  gate.wait();let read=call(&consumer,Command::Read{mailbox_id:m,instance_id:id(n),finish_if_empty:true});
  let Reply::Snapshot{closed,pending,..}=read else{panic!()};
  match submitted.join().unwrap(){Reply::Accepted=>{assert!(!closed);assert_eq!(pending.len(),1);},reply=>{rejected(reply,"session_failed");assert!(closed);assert!(pending.is_empty());}}
 }
 process.stop().unwrap();
}

#[test]
fn no_listener_replacement_and_sigterm_independent_of_open_lease(){
 use std::{io::BufRead,process::{Command,Stdio}};
 let mut process=start();
 let failed=Process::start(std::path::Path::new("/mrc-mailbox-fixture-missing"));assert!(failed.is_err());
 // Another service must not replace either live socket.
 let second=Command::new(env!("CARGO_BIN_EXE_mrc-mailbox")).args(["--socket",process.owner.socket.to_str().unwrap(),"--consumer-socket",process.consumer.to_str().unwrap()]).output().unwrap();assert!(!second.status.success());accepted(call(&process.owner,protocol::interfaces::mailbox::Command::Ping));
 let directory=tempfile::tempdir().unwrap();let socket=directory.path().join("owner.sock");let consumer=directory.path().join("consumer.sock");
 let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-mailbox")).arg("--socket").arg(&socket).arg("--consumer-socket").arg(&consumer).arg("--lease-stdin").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
 let mut line=String::new();std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();assert!(matches!(serde_json::from_str::<Reply>(&line).unwrap(),Reply::Ready{..}));
 assert_eq!(unsafe{libc::kill(child.id()as i32,libc::SIGTERM)},0);
 let deadline=std::time::Instant::now()+std::time::Duration::from_secs(5);
 loop {if let Some(status)=child.try_wait().unwrap(){assert!(status.success());break;}if std::time::Instant::now()>deadline{let _=child.kill();let _=child.wait();panic!("SIGTERM blocked on open stdin lease");}std::thread::sleep(std::time::Duration::from_millis(10));}
 assert!(!socket.exists());assert!(!consumer.exists());process.stop().unwrap();
}
