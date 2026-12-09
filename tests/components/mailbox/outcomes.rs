//! A standalone, unfamiliar consumer produces results; no Host/Run/UI required.
use mrc_mailbox::client::{Client,Process};
use protocol::{TraceId, interfaces::mailbox::*};
use serde_json::json;
fn id(n:usize)->TraceId{format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()}
fn call(c:&Client,command:Command)->Reply{c.command(id(999),command).unwrap()}
fn accepted(r:Reply){assert!(matches!(r,Reply::Accepted),"{r:?}");}
fn rejected(r:Reply,expected:&str){assert!(matches!(&r,Reply::Error{code,uncertain:false} if code.as_str()==expected),"{r:?}");}
fn start()->Process{Process::start(std::path::Path::new(env!("CARGO_BIN_EXE_mrc-mailbox"))).unwrap()}
fn description(bound:usize)->LiveDescription{LiveDescription{
 component:"counter".into(),interface:"counter-live".into(),version:7,
 schema:json!({"oneOf":[
  {"type":"object","x-mrc-command":true,"x-mrc-outcome":"owner_reply","properties":{"type":{"const":"peek"}},"required":["type"],"additionalProperties":false},
  {"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","properties":{"type":{"const":"notice"}},"required":["type"],"additionalProperties":false}]}),
 response:Some(json!({"x-mrc-operation-results":{"peek":{"type":"object","properties":{"count":{"type":"integer"}},"required":["count"],"additionalProperties":false}}})),
 max_response_bytes:Some(bound),
}}
fn create(p:&Process,bound:usize)->Reference{
 let Reply::Created{mailbox_id,..}=call(&p.owner,Command::Create{instance_id:id(1),component:"counter".into(),set_id:None})else{panic!("allocation")};
 accepted(call(&Client{socket:p.consumer.clone()},Command::PublishDescription{mailbox_id,instance_id:id(1),description:description(bound)}));
 mailbox_id
}
fn correlation(mailbox_id:Reference,n:usize,operation:&str)->LiveCorrelation{LiveCorrelation{mailbox_id,instance_id:id(1),submission_id:id(n),interface:"counter-live".into(),version:7,operation:operation.into()}}
fn submit(p:&Process,mailbox_id:Reference,n:usize,operation:&str)->Reply{call(&p.owner,Command::Submit{mailbox_id,instance_id:id(1),submission_id:id(n),interface:"counter-live".into(),version:7,command:json!({"type":operation})})}
fn observe(p:&Process,c:LiveCorrelation)->LiveObservation{let Reply::Observation{observation}=call(&p.owner,Command::Observe{correlation:c,wait_ms:0})else{panic!("observation")};observation}

#[test]
fn wait_read_wakes_for_new_input_and_published_position_is_inspectable(){
 let mut p=start();
 let mailbox_id=create(&p,1024);
 let consumer=Client{socket:p.consumer.clone()};
 let position=json!({"phase":"paused","dispatched":1});
 accepted(call(&consumer,Command::PublishPosition{mailbox_id,instance_id:id(1),position:position.clone()}));
 assert!(matches!(call(&p.owner,Command::Inspect{mailbox_id,instance_id:id(1)}),Reply::Snapshot{position:Some(v),..} if v==position));
 accepted(submit(&p,mailbox_id,8,"notice"));
 let waiter=std::thread::spawn(move||call(&consumer,Command::WaitRead{mailbox_id,instance_id:id(1),known:vec![id(8)],wait_ms:1000}));
 accepted(submit(&p,mailbox_id,9,"notice"));
 assert!(matches!(waiter.join().unwrap(),Reply::Snapshot{pending,..} if pending.iter().map(|m|m.submission_id).collect::<Vec<_>>()==[id(8),id(9)]));
 p.stop().unwrap();
}
#[test]
fn consumption_is_not_a_result_and_owner_results_are_correlated_and_retained(){
 let mut p=start();let mailbox_id=create(&p,1024);let consumer=Client{socket:p.consumer.clone()};let c=correlation(mailbox_id,10,"peek");
 accepted(submit(&p,mailbox_id,10,"peek"));assert!(!observe(&p,c.clone()).consumed);
 accepted(submit(&p,mailbox_id,11,"peek"));
 accepted(call(&consumer,Command::Respond{correlation:correlation(mailbox_id,11,"peek"),outcome:LiveOutcome::Result{value:json!({"count":9})}}));
 assert!(observe(&p,c.clone()).outcome.is_none());
 assert_eq!(observe(&p,correlation(mailbox_id,11,"peek")).outcome,Some(LiveOutcome::Result{value:json!({"count":9})}));
 rejected(call(&consumer,Command::Observe{correlation:c.clone(),wait_ms:0}),"input_invalid");
 rejected(call(&p.owner,Command::Respond{correlation:c.clone(),outcome:LiveOutcome::Result{value:json!({"count":4})}}),"input_invalid");
 accepted(call(&consumer,Command::Ack{mailbox_id,instance_id:id(1),submission_ids:vec![id(10)]}));
 let observed=observe(&p,c.clone());assert!(observed.consumed&&observed.response_promised);assert!(observed.outcome.is_none());
 assert!(matches!(call(&consumer,Command::Read{mailbox_id,instance_id:id(1),finish_if_empty:true}),Reply::Snapshot{closed:false,..}));
 let observer=p.owner.clone();let waiting_c=c.clone();
 let wait=std::thread::spawn(move||call(&observer,Command::Observe{correlation:waiting_c,wait_ms:1000}));
 let outcome=LiveOutcome::Result{value:json!({"count":4})};
 let mut wrong=c.clone();wrong.version+=1;rejected(call(&consumer,Command::Respond{correlation:wrong,outcome:outcome.clone()}),"conflict");
 accepted(call(&consumer,Command::Respond{correlation:c.clone(),outcome:outcome.clone()}));
 assert!(matches!(wait.join().unwrap(),Reply::Observation{observation} if observation.outcome==Some(outcome.clone())));
 accepted(call(&consumer,Command::Respond{correlation:c.clone(),outcome:outcome.clone()}));
 rejected(call(&consumer,Command::Respond{correlation:c.clone(),outcome:LiveOutcome::Result{value:json!({"count":5})}}),"conflict");
 // A new connection recovers the exact outcome without another submission.
 assert_eq!(observe(&p,c.clone()).outcome,Some(outcome.clone()));
 accepted(call(&consumer,Command::Close{mailbox_id,instance_id:id(1)}));
 assert_eq!(observe(&p,c.clone()).outcome,Some(outcome.clone()));assert!(observe(&p,c.clone()).closed);
 rejected(call(&consumer,Command::Respond{correlation:c.clone(),outcome}),"session_failed");
 accepted(call(&p.owner,Command::Retire{mailbox_id,instance_id:id(1)}));
 accepted(call(&p.owner,Command::Remove{mailbox_id,instance_id:id(1)}));
 rejected(call(&p.owner,Command::Observe{correlation:c,wait_ms:0}),"not_found");p.stop().unwrap();
}

#[test]
fn released_address_never_retargets_recreated_instance_or_reply(){
 let mut p=start();let old=create(&p,1024);let consumer=Client{socket:p.consumer.clone()};
 accepted(submit(&p,old,20,"peek"));let previous=correlation(old,20,"peek");
 accepted(call(&p.owner,Command::Retire{mailbox_id:old,instance_id:id(1)}));
 // Explicit owner removal ends retention, including an unobserved request.
 accepted(call(&p.owner,Command::Remove{mailbox_id:old,instance_id:id(1)}));
 let replacement=create(&p,1024);assert_ne!(old,replacement);
 accepted(submit(&p,replacement,20,"peek"));
 let outcome=LiveOutcome::Result{value:json!({"count":21})};
 rejected(call(&consumer,Command::Respond{correlation:previous.clone(),outcome:outcome.clone()}),"not_found");
 rejected(submit(&p,old,21,"peek"),"not_found");
 rejected(call(&consumer,Command::Close{mailbox_id:old,instance_id:id(1)}),"not_found");
 rejected(call(&p.owner,Command::Observe{correlation:previous,wait_ms:0}),"not_found");
 let fresh=correlation(replacement,20,"peek");
 let before=observe(&p,fresh.clone());assert!(!before.closed);assert!(before.outcome.is_none());assert!(!before.consumed);
 accepted(call(&consumer,Command::Respond{correlation:fresh.clone(),outcome:outcome.clone()}));
 assert_eq!(observe(&p,fresh).outcome,Some(outcome));p.stop().unwrap();
}

#[test]
fn bounds_fail_before_acceptance_or_consumption_and_owner_failures_keep_evidence(){
 let mut p=start();let mailbox_id=create(&p,MAX_RESPONSE_BYTES-100);let consumer=Client{socket:p.consumer.clone()};
 for n in 10..14{accepted(submit(&p,mailbox_id,n,"peek"));}
 rejected(submit(&p,mailbox_id,14,"peek"),"response_limit");
 rejected(call(&p.owner,Command::Observe{correlation:correlation(mailbox_id,14,"peek"),wait_ms:0}),"not_found");
 rejected(call(&consumer,Command::Respond{correlation:correlation(mailbox_id,10,"peek"),outcome:LiveOutcome::Result{value:json!("x".repeat(MAX_RESPONSE_BYTES-110))}}),"response_limit");
 assert!(!observe(&p,correlation(mailbox_id,10,"peek")).consumed);
 let failure=LiveOutcome::Failure{code:"dependency_error".parse().unwrap(),uncertain:true,report_id:Some(id(90))};
 accepted(call(&consumer,Command::Respond{correlation:correlation(mailbox_id,10,"peek"),outcome:failure.clone()}));
 assert_eq!(observe(&p,correlation(mailbox_id,10,"peek")).outcome,Some(failure));
 // Retained result capacity is not recycled by acknowledgements or reads.
 rejected(submit(&p,mailbox_id,14,"peek"),"response_limit");
 accepted(submit(&p,mailbox_id,20,"notice"));
 rejected(call(&consumer,Command::Respond{correlation:correlation(mailbox_id,20,"notice"),outcome:LiveOutcome::Result{value:json!({})}}),"input_invalid");
 let observed=observe(&p,correlation(mailbox_id,20,"notice"));assert!(!observed.response_promised&&observed.outcome.is_none());
 // A consumer closing without replying is not an owner failure/result.
 accepted(call(&consumer,Command::Close{mailbox_id,instance_id:id(1)}));let observed=observe(&p,correlation(mailbox_id,11,"peek"));
 assert!(observed.closed&&observed.outcome.is_none());p.stop().unwrap();
}

#[test]
fn receipt_retention_is_explicit_and_one_open_mailbox_reclaims_consumed_controls(){
 let mut p=start();let mailbox_id=create(&p,1024);let consumer=Client{socket:p.consumer.clone()};
 // Consumption alone must not silently remove observation or deduplication.
 for n in 100..100+MAX_MESSAGES{
  accepted(submit(&p,mailbox_id,n,"notice"));
  accepted(call(&consumer,Command::Ack{mailbox_id,instance_id:id(1),submission_ids:vec![id(n)]}));
 }
 rejected(submit(&p,mailbox_id,999,"notice"),"response_limit");
 for n in 100..100+MAX_MESSAGES{
  let c=correlation(mailbox_id,n,"notice");assert!(observe(&p,c.clone()).consumed);
  accepted(call(&p.owner,Command::ReleaseSubmission{correlation:c}));
 }
 // Explicit release before consumption ends observation, not pending delivery,
 // its capacity reservation, or deduplication while it is still pending.
 for n in 200..200+MAX_MESSAGES{
  accepted(submit(&p,mailbox_id,n,"notice"));let c=correlation(mailbox_id,n,"notice");
  let mut wrong=c.clone();wrong.operation="peek".into();
  rejected(call(&p.owner,Command::ReleaseSubmission{correlation:wrong}),"conflict");
  rejected(call(&consumer,Command::ReleaseSubmission{correlation:c.clone()}),"input_invalid");
  accepted(call(&p.owner,Command::ReleaseSubmission{correlation:c.clone()}));
  rejected(call(&p.owner,Command::Observe{correlation:c,wait_ms:0}),"not_found");
  accepted(submit(&p,mailbox_id,n,"notice"));
  rejected(submit(&p,mailbox_id,n,"peek"),"input_invalid");
 }
 rejected(submit(&p,mailbox_id,999,"notice"),"response_limit");
 assert!(matches!(call(&consumer,Command::Read{mailbox_id,instance_id:id(1),finish_if_empty:false}),Reply::Snapshot{closed:false,pending,acknowledged,..} if pending.len()==MAX_MESSAGES&&acknowledged.is_empty()));
 accepted(call(&consumer,Command::Ack{mailbox_id,instance_id:id(1),submission_ids:(200..200+MAX_MESSAGES).map(id).collect()}));
 for n in 1000..1000+2*MAX_MESSAGES{
  accepted(submit(&p,mailbox_id,n,"notice"));
  accepted(call(&p.owner,Command::ReleaseSubmission{correlation:correlation(mailbox_id,n,"notice")}));
  accepted(call(&consumer,Command::Ack{mailbox_id,instance_id:id(1),submission_ids:vec![id(n)]}));
 }
 assert!(matches!(call(&p.owner,Command::Inspect{mailbox_id,instance_id:id(1)}),Reply::Snapshot{closed:false,pending,acknowledged,..} if pending.is_empty()&&acknowledged.is_empty()));
 p.stop().unwrap();
}
