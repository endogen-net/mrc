use protocol::interfaces::queue::QueuedSubmission;
use super::*;
use serde_json::json;
use super::tests::{state,request,trace,session};

#[tokio::test]
async fn mailbox_delivery_and_inspection_do_not_interpret_owner_commands() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());
    let release=dir.path().join("release");
    let call=invocation(1,format!("while [ ! -f '{}' ]; do sleep 0.01; done",release.display()));
    assert!(matches!(dispatch(&shared,request(1,Command::Submit{invocation:call,session_id:None,mailbox:true,required_registrations:vec![]})),Reply::Submitted{..}));
    until(||shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.is_some()).await;
    let payload=json!({"type":"future_owner_operation","nested":{"value":42}});
    let mailbox_id=shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.as_ref().unwrap().mailbox_id;
    let owner=shared.lock().unwrap().mailboxes.owner.clone();
    assert!(matches!(owner.command(trace(1),protocol::interfaces::mailbox::Command::PublishDescription{mailbox_id,instance_id:trace(1),description:protocol::interfaces::mailbox::LiveDescription{response:None,max_response_bytes:None,component:"runtime".into(),interface:"fixture".into(),version:1,schema:json!({"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","properties":{"type":{"const":"future_owner_operation"}}})}}).unwrap(),protocol::interfaces::mailbox::Reply::Accepted));
    let command=Command::MailboxSubmit{mailbox_id,interface:"fixture".into(),version:1,invocation_id:trace(1),submission_id:trace(3),command:payload.clone()};
    assert!(matches!(dispatch(&shared,request(9,command)),Reply::Accepted{}));
    let Reply::Mailbox{component,pending,acknowledged,..}=dispatch(&shared,request(9,Command::MailboxInspect{invocation_id:trace(1)})) else {panic!("snapshot")};
    assert_eq!(component,"runtime");assert!(acknowledged.is_empty());
    assert_eq!(pending,vec![protocol::interfaces::mailbox::Message{submission_id:trace(3),command:payload.clone()}]);
    assert!(matches!(dispatch(&shared,request(9,Command::MailboxSubmit{mailbox_id,interface:"fixture".into(),version:1,invocation_id:trace(2),submission_id:trace(3),command:payload.clone()})),Reply::Error{..}));
    std::fs::write(&release,"").unwrap();exited(&shared,1).await;
    assert!(matches!(dispatch(&shared,request(9,Command::MailboxSubmit{mailbox_id,interface:"fixture".into(),version:1,invocation_id:trace(1),submission_id:trace(4),command:payload})),Reply::Error{..}));
}

#[tokio::test]
async fn no_mailbox_selection_preserves_config_and_rejects_prebound_payloads() {
    let directory=tempfile::tempdir().unwrap();let shared=state(directory.path());
    let captured=directory.path().join("unbound.json");
    let mut call=invocation(1,format!("cat > {}",captured.display()));
    call.payload["config"]=json!({"control":{"socket_path":"/opaque/owner.sock","session_id":"opaque"}});
    let original=call.payload.clone();
    assert!(matches!(dispatch(&shared,request(1,Command::Submit{invocation:call,session_id:None,mailbox:false,required_registrations:vec![]})),Reply::Submitted{..}));
    exited(&shared,1).await;
    let frozen:serde_json::Value=serde_json::from_slice(&std::fs::read(&captured).unwrap()).unwrap();
    assert_eq!(frozen["config"],original["config"]);assert!(frozen.get("mailbox").is_none());
    for selected in [false,true] {
        let mut bound=invocation(2,"exit 0".into());
        bound.payload["mailbox"]=json!({"socket_path":"/untrusted/consumer.sock","invocation_id":trace(2)});
        assert!(matches!(dispatch(&shared,request(2,Command::Submit{invocation:bound,session_id:None,mailbox:selected,required_registrations:vec![]})),Reply::Error{code,uncertain:false} if code.as_str()=="input_invalid"));
    }
}

#[tokio::test]
async fn direct_mailbox_needs_no_session_and_preserves_opaque_config() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());
    let session=session(&shared);let gate=dir.path().join("release");
    let captured=dir.path().join("input.json");
    let mut call=invocation(1,format!("cat > '{}'; while [ ! -f '{}' ]; do sleep 0.01; done",captured.display(),gate.display()));
    call.payload["config"]["control"]=json!({"socket_path":"/tmp/owner.sock","session_id":"not-admitted"});
    assert!(matches!(dispatch(&shared,request(1,Command::Submit{invocation:call,session_id:None,mailbox:true,required_registrations:vec![]})),Reply::Submitted{..}));
    until(||shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.is_some()).await;
    assert!(matches!(dispatch(&shared,request(9,Command::MailboxInspect{invocation_id:trace(1)})),Reply::Mailbox{closed:false,..}));
    until(||std::fs::read(&captured).ok().and_then(|b|serde_json::from_slice::<serde_json::Value>(&b).ok()).is_some()).await;
    let frozen:serde_json::Value=serde_json::from_slice(&std::fs::read(&captured).unwrap()).unwrap();
    assert_eq!(frozen["config"]["control"],json!({"socket_path":"/tmp/owner.sock","session_id":"not-admitted"}));
    assert!(frozen["mailbox"].get("session_id").is_none());
    assert_eq!(frozen["mailbox"]["invocation_id"],json!(trace(1)));
    assert_eq!(frozen["mailbox"]["socket_path"],shared.lock().unwrap().mailboxes.consumer.to_string_lossy().as_ref());
    assert!(matches!(dispatch(&shared,request(9,Command::ListMailboxes{session_id:session})),Reply::Mailboxes{invocation_ids} if invocation_ids.is_empty()));
    std::fs::write(&gate,"").unwrap();exited(&shared,1).await;
}

#[tokio::test]
async fn session_commands_require_existing_open_owner_and_bind_consumer_socket() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());
    assert!(matches!(submit(&shared,1,Some("unknown"),"exit 0".into()),Reply::Error{code,..} if code.as_str()=="not_found"));
    assert!(shared.lock().unwrap().activities.is_empty());
    let Reply::SessionOpened{session_id}=dispatch(&shared,request(8,Command::OpenSession{}))else{panic!("open")};
    let captured=dir.path().join("input.json");let gate=dir.path().join("release");
    let mut call=invocation(2,format!("cat > '{}'; while [ ! -f '{}' ]; do sleep 0.01; done",captured.display(),gate.display()));
    call.payload["config"]["control"]=json!({"socket_path":"/tmp/owner.sock","session_id":"wrong"});
    dispatch(&shared,request(2,Command::Submit{invocation:call,session_id:Some(session_id.clone()),mailbox:true,required_registrations:vec![]}));
    assert!(matches!(dispatch(&shared,request(9,Command::CloseSession{session_id:session_id.clone()})),Reply::Error{code,..} if code.as_str()=="conflict"));
    until(||std::fs::read(&captured).ok().and_then(|b|serde_json::from_slice::<serde_json::Value>(&b).ok()).is_some()).await;
    let frozen:serde_json::Value=serde_json::from_slice(&std::fs::read(captured).unwrap()).unwrap();
    assert_eq!(frozen["config"]["control"],json!({"socket_path":"/tmp/owner.sock","session_id":"wrong"}));
    assert_eq!(frozen["mailbox"]["session_id"],session_id);
    assert_eq!(frozen["mailbox"]["invocation_id"],json!(trace(2)));
    assert_eq!(frozen["mailbox"]["socket_path"],shared.lock().unwrap().mailboxes.consumer.to_string_lossy().as_ref());
    std::fs::write(gate,"").unwrap();exited(&shared,2).await;
    assert!(matches!(dispatch(&shared,request(9,Command::CloseSession{session_id:session_id.clone()})),Reply::SessionClosed{..}));
    assert!(matches!(submit(&shared,3,Some(&session_id),"exit 0".into()),Reply::Error{code,..} if code.as_str()=="not_found"));
}

fn idle_drain(shared: &Shared,collection:String) {
    let session=session(shared);
    let mut state = shared.lock().unwrap();
    state.units.enqueue(trace(80), session.clone(), crate::scheduling::storage::Work::QueueDrain{queue_id:collection.clone()}).unwrap();
    state.units.dispatch(trace(80)).unwrap();
    state.queue_enabled.insert(collection,session.clone());
}

#[tokio::test]
async fn idle_drain_failure_releases_without_another_settlement() {
    for unresolved in [true, false] {
    let dir = tempfile::tempdir().unwrap();
    let shared = state(dir.path());let session=session(&shared);
    if !unresolved {
        // A retained activity with the same ID makes extracted admission fail.
        submit(&shared, 10, None, "exit 0".into());
        exited(&shared, 10).await;
    }
    {
        let mut state = shared.lock().unwrap();
        let mut queue = mrc_queue::submissions::Store::open(&dir.path().join("queue.sqlite")).unwrap();let collection=queue.create_queue().unwrap();
        std::fs::write(dir.path().join("collection-id"),&collection).unwrap();
        let mut invocation = invocation(10, "exit 0".into());
        invocation.payload["input"]["prompt"] = json!("task");
        queue.append(trace(10), &QueuedSubmission {text:"original".into(),
            queue_id:collection.clone(), origin_id: None, mailbox: true, invocation,
        }).unwrap();
        if unresolved { queue.take(&collection).unwrap().unwrap(); }
        state.queue = Some(queue);
    }
    let collection=std::fs::read_to_string(dir.path().join("collection-id")).unwrap_or_else(|_|uuid::Uuid::new_v4().to_string());idle_drain(&shared,collection.clone());
    submit(&shared, 2, Some(&session), "exit 0".into());
    {
        let mut state = shared.lock().unwrap();
        advance_queues(&mut state, &shared);
        assert!(!state.units.units().contains_key(&trace(80)));
        assert_eq!(state.queue.as_mut().unwrap().snapshot(&collection).unwrap().unresolved.len(), 1);
        units::advance(&mut state, &shared);
    }
    exited(&shared, 2).await;
    }
}

#[tokio::test]
async fn stopping_waiting_drain_dispatches_successor_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let shared = state(dir.path());let session=session(&shared);
    {
        let mut state = shared.lock().unwrap();
        let mut queue=mrc_queue::submissions::Store::open(&dir.path().join("queue.sqlite")).unwrap();let collection=queue.create_queue().unwrap();std::fs::write(dir.path().join("collection-id"),&collection).unwrap();state.queue=Some(queue);
        state.max_active = 0;
        state.units.enqueue(trace(80), session.clone(), crate::scheduling::storage::Work::QueueDrain{queue_id:collection.clone()}).unwrap();
    }
    submit(&shared, 2, Some(&session), "exit 0".into());
    let collection=std::fs::read_to_string(dir.path().join("collection-id")).unwrap();
    shared.lock().unwrap().max_active = 1;
    assert!(matches!(dispatch(&shared, request(90, Command::QueueStop {command:RuntimeControl::Steering{text:"owner prepared stop and handoff".into()}, queue_id:collection.clone() })), Reply::Queue { .. }));
    exited(&shared, 2).await;
    assert!(!shared.lock().unwrap().units.units().contains_key(&trace(80)));
}

#[tokio::test]
async fn drain_waits_for_live_child_then_releases_session() {
    for confirmed in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let shared = state(dir.path());let session=session(&shared);
        let collection=std::fs::read_to_string(dir.path().join("collection-id")).unwrap_or_else(|_|uuid::Uuid::new_v4().to_string());idle_drain(&shared,collection.clone());
        {
            let mut state = shared.lock().unwrap();
            state.units.execution_started(&session, trace(80), trace(81)).unwrap();
            state.queue_enabled.remove(&collection);
        }
        submit(&shared, 2, Some(&session), "exit 0".into());
        {
            let mut state = shared.lock().unwrap();
            advance_queues(&mut state, &shared);
            units::advance(&mut state, &shared);
            assert_eq!(state.activities[&trace(2).to_string()].info.state, ActivityState::Waiting);
            if confirmed { state.units.settled(&session,trace(80),trace(81),false).unwrap(); }
            else { units::retire_failed(&mut state,&session,trace(80)).unwrap(); }
            advance_queues(&mut state, &shared);
            units::advance(&mut state, &shared);
        }
        exited(&shared,2).await;
    }
}

#[tokio::test]
async fn waiting_invocation_composes_current_registrations_only_at_dispatch() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);let gate=dir.path().join("release");
    submit(&shared,1,Some(&session),format!("while [ ! -f '{}' ]; do sleep 0.01; done",gate.display()));
    let owner=match dispatch(&shared,request(8,Command::AcquirePresence{})){Reply::Presence{presence_id,..}=>presence_id,_=>panic!("presence")};
    let register=|name:&str| Registration{scope:Scope::Session{session_id:session.clone()},target:protocol::output::Target{producer_sockets:Default::default(),id:"viewer".into(),socket_path:format!("/tmp/{name}.sock"),select:protocol::output::Selection{kinds:vec![protocol::output::Kind::Data],..Default::default()}}};
    let old=match dispatch(&shared,request(8,Command::Register{presence_id:owner,registration:register("old")})){Reply::Registered{reference}=>reference,_=>panic!("registration")};
    submit(&shared,2,Some(&session),"exit 0".into());
    assert!(shared.lock().unwrap().activities[&trace(2).to_string()].output_targets.is_empty());
    dispatch(&shared,request(8,Command::Unregister{reference:old}));
    dispatch(&shared,request(8,Command::Register{presence_id:owner,registration:register("new")}));
    std::fs::write(gate,"").unwrap();exited(&shared,2).await;
    assert_eq!(shared.lock().unwrap().activities[&trace(2).to_string()].output_targets[0].socket_path,"/tmp/new.sock");
}
fn invocation(id:u8,script:String)->Invocation {
    Invocation{reporting_component:None,retention:Default::default(),endpoint:protocol::interfaces::invocation::Endpoint{client:None,ssh:None,discovery:None,command:"/bin/sh".into(),args:vec!["-c".into(),script]},cwd:None,
        payload:json!({"protocol":"mrc-component","version":1,"trace_id":trace(id),"operation":"test","input":{},"config":{}})}
}
fn submit(shared:&Shared,id:u8,session:Option<&str>,script:String)->Reply {
    dispatch(shared,request(id,Command::Submit{invocation:invocation(id,script),session_id:session.map(Into::into),mailbox:session.is_some(),required_registrations:vec![]}))
}
pub(super) async fn until(mut predicate:impl FnMut()->bool) {
    tokio::time::timeout(std::time::Duration::from_secs(3),async{while !predicate(){tokio::time::sleep(std::time::Duration::from_millis(5)).await;}}).await.unwrap();
}
async fn exited(shared:&Shared,id:u8) {until(||shared.lock().unwrap().activities.get(&trace(id).to_string()).is_some_and(|a|a.info.state==ActivityState::Exited&&a.info.mailbox_retirement!=Some(MailboxRetirement::Pending))).await;}
pub(super) async fn ready(shared:&Shared,n:u8){
    until(||shared.lock().unwrap().activities[&trace(n).to_string()].mailbox.is_some()).await;
    let mailbox_id=shared.lock().unwrap().activities[&trace(n).to_string()].mailbox.as_ref().unwrap().mailbox_id;
    let owner=shared.lock().unwrap().mailboxes.owner.clone();
    assert!(matches!(owner.command(trace(n),protocol::interfaces::mailbox::Command::PublishDescription{mailbox_id,instance_id:trace(n),description:protocol::interfaces::mailbox::LiveDescription{response:None,max_response_bytes:None,component:"runtime".into(),interface:"run".into(),version:1,schema:protocol::schemas::generated::<protocol::interfaces::run::RuntimeControl>()}}).unwrap(),protocol::interfaces::mailbox::Reply::Accepted));
}
#[tokio::test]
async fn owner_settlement_controls_session_release_not_just_process_exit(){
 for uncertain in [true,false]{
  let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);
  let gate=dir.path().join("release");let marker=dir.path().join("successor");
  let context=mrc_reporting::Reporter::new("fixture-owner","test").context(Some(trace(1)),None,None);
  let mut report=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,"fixture_failed","Fixture failure",Default::default()).unwrap();
  report.outcome=Some(protocol::message::ErrorOutcome::Failed);report.settlement=uncertain.then_some(protocol::message::Settlement::Uncertain);
  let line=serde_json::to_string(&report).unwrap();
  let mut owner=invocation(1,format!("while [ ! -f '{}' ]; do sleep 0.01; done; printf '%s\\n' '{}' >&2; exit 1",gate.display(),line));
  owner.reporting_component=Some("fixture-owner".into());
  assert!(matches!(dispatch(&shared,request(1,Command::Submit{invocation:owner,session_id:Some(session.clone()),mailbox:false,required_registrations:vec![]})),Reply::Submitted{..}));
  assert!(matches!(submit(&shared,2,Some(&session),format!("touch '{}'",marker.display())),Reply::Submitted{..}));
  assert_eq!(shared.lock().unwrap().activities[&trace(2).to_string()].info.state,ActivityState::Waiting);
  std::fs::write(gate,"").unwrap();exited(&shared,1).await;
  assert_eq!(shared.lock().unwrap().activities[&trace(1).to_string()].info.result.as_ref().unwrap().uncertain,uncertain);
  exited(&shared,2).await;
  assert!(marker.exists());
 }
}
#[tokio::test]
async fn cancelled_run_keeps_effects_uncertain_and_accepts_another_prompt() {
    let dir=tempfile::tempdir().unwrap();
    let shared=state(dir.path());
    let session=session(&shared);
    let ready=dir.path().join("ready");
    let next=dir.path().join("next");
    let report_path=dir.path().join("cancelled.json");
    let context=mrc_reporting::Reporter::new("mrc-run","test").context(Some(trace(1)),None,None);
    let mut facts=serde_json::Map::new();
    facts.insert(protocol::interfaces::run::CANCEL_WORK_STOPPED.into(),json!(true));
    let mut report=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,
        "cancelled","Run cancelled",facts).unwrap();
    report.outcome=Some(protocol::message::ErrorOutcome::Failed);
    report.settlement=Some(protocol::message::Settlement::Uncertain);
    std::fs::write(&report_path,format!("{}\n",serde_json::to_string(&report).unwrap())).unwrap();
    let script=format!("trap 'cat {} >&2; exit 1' TERM; cat >/dev/null; touch {}; while :; do sleep 0.02; done",
        report_path.display(),ready.display());
    let mut owner=invocation(1,script);
    owner.reporting_component=Some("mrc-run".into());
    assert!(matches!(dispatch(&shared,request(1,Command::Submit{invocation:owner,session_id:Some(session.clone()),mailbox:false,required_registrations:vec![]})),Reply::Submitted{..}));
    until(||ready.exists()).await;
    assert!(matches!(dispatch(&shared,request(9,Command::Cancel{invocation_id:trace(1)})),Reply::CancelRequested{requested:true,..}));
    exited(&shared,1).await;
    assert!(shared.lock().unwrap().activities[&trace(1).to_string()].info.result.as_ref().unwrap().uncertain);
    until(||matches!(dispatch(&shared,request(90,Command::UnitStatus{session_id:session.clone()})),Reply::Units{active:None,interruption:None,..})).await;
    assert!(matches!(submit(&shared,2,Some(&session),format!("touch {}",next.display())),Reply::Submitted{..}));
    exited(&shared,2).await;
    assert!(next.exists());
}

#[tokio::test]
async fn confirmed_graceful_cancel_releases_session_to_successor() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);
    let marker=dir.path().join("ready");let next=dir.path().join("next");
    let script=format!("trap 'exit 7' TERM; cat >/dev/null; touch '{}'; while :; do sleep 0.02; done",marker.display());
    assert!(matches!(submit(&shared,1,Some(&session),script),Reply::Submitted{..}));
    until(||marker.exists()).await;
    assert!(matches!(dispatch(&shared,request(9,Command::Cancel{invocation_id:trace(1)})),Reply::CancelRequested{requested:true,..}));
    exited(&shared,1).await;
    {
        let locked=shared.lock().unwrap();
        let result=locked.activities[&trace(1).to_string()].info.result.as_ref().unwrap();
        assert!(result.cancellation_requested && !result.uncertain,"{result:?}");
    }
    until(||matches!(dispatch(&shared,request(90,Command::UnitStatus{session_id:session.clone()})),Reply::Units{active:None,interruption:None,..})).await;
    assert!(matches!(submit(&shared,2,Some(&session),format!("touch '{}'",next.display())),Reply::Submitted{..}));
    exited(&shared,2).await;assert!(next.exists());
}
#[tokio::test]
async fn session_fifo_accepts_without_executing_and_direct_does_not_wait() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);
    let gate=dir.path().join("release");let log=dir.path().join("order");
    assert!(matches!(submit(&shared,1,Some(&session),format!("while [ ! -f '{}' ]; do sleep 0.01; done; echo one >> '{}'",gate.display(),log.display())),Reply::Submitted{..}));
    assert!(matches!(submit(&shared,2,Some(&session),format!("echo two >> '{}'",log.display())),Reply::Submitted{..}));
    assert_eq!(shared.lock().unwrap().activities[&trace(2).to_string()].info.state,ActivityState::Waiting);
    assert!(!log.exists());
    submit(&shared,3,None,"exit 0".into());exited(&shared,3).await;
    std::fs::write(gate,"").unwrap();exited(&shared,2).await;
    assert_eq!(std::fs::read_to_string(log).unwrap(),"one\ntwo\n");
}
#[tokio::test]
async fn composed_owner_keeps_turn_between_children_at_capacity_one_and_controls_bypass_waiting() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);shared.lock().unwrap().max_active=1;
    let gate=dir.path().join("release");
    let reply=dispatch(&shared,request(1,Command::SubmitUnit{invocation:invocation(1,format!("while [ ! -f '{}' ]; do sleep 0.01; done",gate.display())),session_id:session.clone()}));
    assert!(matches!(reply,Reply::Submitted{..}));
    submit(&shared,4,Some(&session),"exit 0".into());
    for id in [2,3] {
        assert!(matches!(dispatch(&shared,request(id,Command::SubmitChild{invocation:invocation(id,"exit 0".into()),session_id:session.clone(),unit_id:trace(1),mailbox:true,required_registrations:vec![]})),Reply::Submitted{..}));
        until(||shared.lock().unwrap().activities[&trace(id).to_string()].mailbox.is_some()).await;
        assert!(matches!(dispatch(&shared,request(8,Command::MailboxInspect{invocation_id:trace(id)})),Reply::Mailbox{..}));
        exited(&shared,id).await;
        assert_eq!(shared.lock().unwrap().activities[&trace(4).to_string()].info.state,ActivityState::Waiting);
    }
    std::fs::write(gate,"").unwrap();exited(&shared,4).await;
}
#[tokio::test]
async fn same_session_composed_owner_waits_for_launching_interaction_without_deadlock() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);
    let gate=dir.path().join("release");let launched=dir.path().join("launched");
    submit(&shared,1,Some(&session),format!("while [ ! -f '{}' ]; do sleep 0.01; done",gate.display()));
    assert!(matches!(dispatch(&shared,request(2,Command::SubmitUnit{invocation:invocation(2,format!("touch '{}'",launched.display())),session_id:session.clone()})),Reply::Submitted{..}));
    assert!(!launched.exists());assert_eq!(shared.lock().unwrap().units.waiting(&session),vec![trace(2)]);
    std::fs::write(gate,"").unwrap();exited(&shared,2).await;assert!(launched.exists());
}

#[tokio::test]
async fn execution_view_keeps_coordinator_out_of_control_and_retains_child_ownership() {
    let dir=tempfile::tempdir().unwrap();let shared=state(dir.path());let session=session(&shared);
    let owner_gate=dir.path().join("owner");let child_gate=dir.path().join("child");
    let wait=|p:&std::path::Path|format!("while [ ! -f '{}' ]; do sleep 0.01; done",p.display());
    dispatch(&shared,request(1,Command::SubmitUnit{invocation:invocation(1,wait(&owner_gate)),session_id:session.clone()}));
    let view=||dispatch(&shared,request(90,Command::SessionExecution{session_id:session.clone()}));
    assert!(matches!(view(),Reply::SessionExecution{unit_id:Some(u),interactions,control_target:None,..} if u==trace(1)&&interactions.is_empty()));
    let mut last_order=0;
    for id in [2,3] {
        dispatch(&shared,request(id,Command::SubmitChild{invocation:invocation(id,wait(&child_gate)),session_id:session.clone(),unit_id:trace(1),mailbox:true,required_registrations:vec![]}));
        ready(&shared,id).await;
        let Reply::SessionExecution{unit_id:Some(unit),interactions,control_target:Some(target),..}=view() else{panic!("active child");};
        assert_eq!(unit,trace(1));assert_eq!(target,trace(id));assert_eq!(interactions.len(),1);assert_eq!(interactions[0].invocation_id,target);
        // Mailbox closure does not turn a finishing interaction into an idle Session.
        assert!(shared.lock().unwrap().activities.get_mut(&trace(id).to_string()).unwrap().mailbox.as_ref().unwrap().close().is_ok());
        assert!(matches!(view(),Reply::SessionExecution{interactions,control_target:None,..} if interactions.len()==1));
        std::fs::write(&child_gate,"").unwrap();exited(&shared,id).await;std::fs::remove_file(&child_gate).unwrap();
        assert!(matches!(view(),Reply::SessionExecution{unit_id:Some(u),interactions,control_target:None,..} if u==trace(1)&&interactions.is_empty()));
        let Reply::Activity{execution,..}=dispatch(&shared,request(90,Command::Inspect{invocation_id:trace(id)}))else{panic!("retained execution");};
        assert_eq!(execution.unit_id,Some(trace(1)));assert!(!execution.coordinator);assert!(execution.order>last_order);last_order=execution.order;
    }
    std::fs::write(owner_gate,"").unwrap();exited(&shared,1).await;
    assert!(matches!(view(),Reply::SessionExecution{unit_id:None,interactions,control_target:None,..} if interactions.is_empty()));
}

fn mailbox_fixture_reply(stream:&mut std::os::unix::net::UnixStream,request:&protocol::interfaces::mailbox::Request,reply:protocol::interfaces::mailbox::Reply) {
    use std::io::Write;
    use protocol::interfaces::mailbox as mailbox;
    let response=mailbox::Response{protocol:mailbox::Protocol::MrcMailbox,version:mailbox::VERSION,
        request_id:request.request_id,trace_id:request.trace_id,report_id:None,reply};
    let mut bytes=protocol::codec::encode(&response,mailbox::MAX_FRAME).unwrap();bytes.push(b'\n');
    stream.write_all(&bytes).unwrap();
}
fn mailbox_fixture_request(stream:&std::os::unix::net::UnixStream)->protocol::interfaces::mailbox::Request {
    use std::io::BufRead;
    let mut bytes=vec![];std::io::BufReader::new(stream).read_until(b'\n',&mut bytes).unwrap();
    protocol::codec::decode(&bytes,protocol::interfaces::mailbox::MAX_FRAME).unwrap()
}

#[tokio::test]
async fn delayed_mailbox_inspection_preserves_errors_without_blocking_host_status_or_cancel() {
    use protocol::interfaces::mailbox as mailbox;
    let directory=tempfile::tempdir().unwrap();let shared=state(directory.path());
    let session_id=session(&shared);let release=directory.path().join("release");
    let call=invocation(1,format!("while [ ! -f '{}' ]; do sleep 0.01; done",release.display()));
    assert!(matches!(dispatch(&shared,request(1,Command::Submit{invocation:call,session_id:Some(session_id.clone()),mailbox:true,required_registrations:vec![]})),Reply::Submitted{..}));
    until(||shared.lock().unwrap().activities[&trace(1).to_string()].mailbox.is_some()).await;
    let socket=directory.path().join("delayed.sock");let listener=std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let (started,observed)=std::sync::mpsc::channel();let (finish,released)=std::sync::mpsc::channel();
    let server=std::thread::spawn(move||{
        let (mut stream,_)=listener.accept().unwrap();let request=mailbox_fixture_request(&stream);
        assert!(matches!(request.command,mailbox::Command::Inspect{..}));started.send(()).unwrap();
        // A regression holding the Host mutex cannot hang this test indefinitely.
        let _=released.recv_timeout(std::time::Duration::from_secs(2));
        mailbox_fixture_reply(&mut stream,&request,mailbox::Reply::Error{code:"dependency_error".parse().unwrap(),uncertain:false});
    });
    {let mut state=shared.lock().unwrap();let entry=state.activities.get_mut(&trace(1).to_string()).unwrap();entry.mailbox=Some(entry.mailbox.as_ref().unwrap().redirected(mrc_mailbox::client::Client{socket}));}
    let inspecting=shared.clone();let query=tokio::task::spawn_blocking(move||dispatch(&inspecting,request(9,Command::SessionExecution{session_id})));
    until(||observed.try_recv().is_ok()).await;
    let before=std::time::Instant::now();
    assert!(matches!(dispatch(&shared,request(9,Command::Status{})),Reply::Status{..}));
    assert!(matches!(dispatch(&shared,request(9,Command::Cancel{invocation_id:trace(1)})),Reply::CancelRequested{requested:true,..}));
    assert!(before.elapsed()<std::time::Duration::from_millis(500));
    finish.send(()).unwrap();
    // Cancellation may settle while the delayed read is in flight.
    assert!(matches!(query.await.unwrap(),Reply::SessionExecution{unit_id:None,..}|Reply::Error{..}));
    server.join().unwrap();std::fs::write(release,"").unwrap();exited(&shared,1).await;
}

#[tokio::test]
async fn failed_or_lost_retirement_keeps_successful_process_result_and_cleanup_uncertainty() {
    use protocol::interfaces::mailbox as mailbox;
    for lost in [false,true] {
        let directory=tempfile::tempdir().unwrap();let shared=state(directory.path());
        let socket=directory.path().join("retire.sock");let listener=std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server=std::thread::spawn(move||{
            let (mut stream,_)=listener.accept().unwrap();let request=mailbox_fixture_request(&stream);
            assert!(matches!(request.command,mailbox::Command::CreateSet{}));
            let set_id=mailbox::Reference{service_id:trace(90),allocation:1.try_into().unwrap()};
            let mailbox_id=mailbox::Reference{service_id:trace(90),allocation:2.try_into().unwrap()};
            mailbox_fixture_reply(&mut stream,&request,mailbox::Reply::CreatedSet{set_id});drop(stream);
            let (mut stream,_)=listener.accept().unwrap();let request=mailbox_fixture_request(&stream);
            let mailbox::Command::Create{instance_id,..}=request.command else{panic!("create member");};
            mailbox_fixture_reply(&mut stream,&request,mailbox::Reply::Created{mailbox_id,instance_id});drop(stream);
            let (mut stream,_)=listener.accept().unwrap();let request=mailbox_fixture_request(&stream);
            assert!(matches!(request.command,mailbox::Command::CloseSet{..}));
            mailbox_fixture_reply(&mut stream,&request,mailbox::Reply::Accepted);drop(stream);
            let (mut stream,_)=listener.accept().unwrap();let request=mailbox_fixture_request(&stream);
            assert!(matches!(request.command,mailbox::Command::Discover{..}));
            mailbox_fixture_reply(&mut stream,&request,mailbox::Reply::Discovery{snapshot:mailbox::DiscoverySnapshot{cursor:mailbox::DiscoveryCursor{set_id,revision:2},closed:true,members:vec![mailbox::DiscoveryMember{mailbox_id,instance_id,component:"runtime".into(),closed:false,description:None}]}});drop(stream);
            let (mut stream,_)=listener.accept().unwrap();let request=mailbox_fixture_request(&stream);
            assert!(matches!(request.command,mailbox::Command::Retire{..}));
            if !lost{mailbox_fixture_reply(&mut stream,&request,mailbox::Reply::Error{code:"dependency_error".parse().unwrap(),uncertain:true});}
        });
        shared.lock().unwrap().mailboxes.owner.socket=socket;
        assert!(matches!(dispatch(&shared,request(1,Command::Submit{invocation:invocation(1,"cat >/dev/null; exit 0".into()),session_id:None,mailbox:true,required_registrations:vec![]})),Reply::Submitted{..}));
        until(||matches!(shared.lock().unwrap().activities[&trace(1).to_string()].info.mailbox_retirement,Some(MailboxRetirement::Failed{..}))).await;
        let Reply::Activity{activity,..}=dispatch(&shared,request(9,Command::Inspect{invocation_id:trace(1)})) else{panic!("activity")};
        let result=activity.result.unwrap();assert_eq!(result.exit_code,Some(0));assert!(!result.uncertain);
        assert!(matches!(activity.mailbox_retirement,Some(MailboxRetirement::Failed{uncertain:true,..})));
        server.join().unwrap();
    }
}
