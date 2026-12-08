use super::*;

#[test]
fn closed_sessions_reclaim_capacity_and_reject_stale_ids_after_restart() {
 let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
 let mut store=Store::open(&path).unwrap();let mut closed=Vec::new();
 for _ in 0..MAX_UNITS+2 {
  let session=store.open_session().unwrap();
  store.enqueue(id(1),session.clone(),Work::QueueDrain{queue_id:"q".into()}).unwrap();
  store.withdraw(&session,id(1)).unwrap();store.close_session(&session).unwrap();
  assert!(store.data.sessions.is_empty());assert!(store.data.schedule.lanes.is_empty());
  closed.push(session);
 }
 drop(store);let mut store=Store::open(&path).unwrap();let current=store.open_session().unwrap();
 for session in closed {
  assert_ne!(session,current);assert!(!store.session_open(&session));
  assert_eq!(store.close_session(&session).unwrap_err().kind(),io::ErrorKind::NotFound);
  assert_eq!(store.enqueue(id(2),session,Work::QueueDrain{queue_id:"q".into()}).unwrap_err().kind(),io::ErrorKind::NotFound);
 }
 assert!(store.session_open(&current));assert!(store.units().is_empty());
}

#[test]
fn open_sessions_still_have_an_admission_bound_and_persist() {
 let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
 let mut store=Store::open(&path).unwrap();let mut sessions=Vec::new();
 for _ in 0..MAX_UNITS {sessions.push(store.open_session().unwrap());}
 assert!(store.open_session().is_err());
 store.close_session(&sessions[0]).unwrap();let replacement=store.open_session().unwrap();
 assert!(store.open_session().is_err());drop(store);let store=Store::open(&path).unwrap();
 assert!(!store.session_open(&sessions[0]));assert!(store.session_open(&replacement));
 assert!(sessions[1..].iter().all(|session|store.session_open(session)));
}

#[test]
fn idle_closed_records_in_current_snapshot_are_released() {
 let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
 let mut data=Snapshot::default();
 for _ in 0..MAX_UNITS {data.sessions.insert(uuid::Uuid::new_v4().to_string(),false);}
 let stale=data.sessions.keys().next().unwrap().clone();
 fs::write(&path,serde_json::to_vec(&data).unwrap()).unwrap();
 let mut store=Store::open(&path).unwrap();
 assert!(store.data.sessions.is_empty());assert!(!store.session_open(&stale));
 assert!(store.open_session().is_ok());drop(store);
 let store=Store::open(&path).unwrap();assert!(!store.data.sessions.contains_key(&stale));
}

#[test]
fn closed_snapshot_entries_with_unresolved_state_reject_instead_of_reclaiming() {
 let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
 for state in ["unit","interruption","lane"] {
  let mut data=Snapshot::default();let session=uuid::Uuid::new_v4().to_string();
  data.sessions.insert(session.clone(),false);
  match state {
   "unit"=>{data.units.insert(id(1),Unit{session_id:session,work:Work::QueueDrain{queue_id:"q".into()},state:ActivityState::Waiting});},
   "interruption"=>{data.interruptions.insert(session,Interruption{id:id(1),previous:vec![]});},
   _=>{data.schedule.lanes.insert(session,Default::default());},
  }
  let bytes=serde_json::to_vec(&data).unwrap();fs::write(&path,&bytes).unwrap();
  assert!(Store::open(&path).is_err(),"{state}");assert_eq!(fs::read(&path).unwrap(),bytes);
 }
}

#[test]
fn close_persistence_failure_does_not_claim_reclamation() {
 let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
 let mut store=Store::open(&path).unwrap();let session=store.open_session().unwrap();
 fs::remove_file(&path).unwrap();fs::create_dir(&path).unwrap();
 assert!(store.close_session(&session).is_err());assert!(store.session_open(&session));
 assert!(store.open_session().is_err());
}

#[test]
fn session_existence_and_closed_lifecycle_survive_restart() {
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
    let mut store=Store::open(&path).unwrap();
    assert!(store.enqueue(id(1),"unknown".into(),Work::QueueDrain{queue_id:"q".into()}).is_err());
    let session=store.open_session().unwrap();
    assert_eq!(uuid::Uuid::parse_str(&session).unwrap().get_version_num(),4);
    drop(store);let mut store=Store::open(&path).unwrap();
    assert!(store.session_open(&session));assert!(store.ready().is_empty());
    store.close_session(&session).unwrap();drop(store);
    let mut store=Store::open(&path).unwrap();assert!(!store.session_open(&session));
    assert!(store.close_session(&session).is_err());
    assert!(store.enqueue(id(1),session,Work::QueueDrain{queue_id:"q".into()}).is_err());
    let next=store.open_session().unwrap();assert!(store.session_open(&next));
}

#[test]
fn close_rejects_live_work_and_succeeds_after_restart() {
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
    let mut store=Store::open(&path).unwrap();let session=store.open_session().unwrap();
    store.enqueue(id(1),session.clone(),Work::QueueDrain{queue_id:"q".into()}).unwrap();
    assert!(store.close_session(&session).is_err());
    store.dispatch(id(1)).unwrap();store.execution_started(&session,id(1),id(2)).unwrap();
    assert!(store.close_session(&session).is_err());
    drop(store);let mut store=Store::open(&path).unwrap();
    store.close_session(&session).unwrap();
}

#[test]
fn previous_snapshot_version_is_rejected_without_rewriting() {
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
    let store=Store::open(&path).unwrap();drop(store);
    let mut value:serde_json::Value=serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value["version"]=serde_json::json!(1);let bytes=serde_json::to_vec(&value).unwrap();
    fs::write(&path,&bytes).unwrap();assert!(Store::open(&path).is_err());
    assert_eq!(fs::read(path).unwrap(),bytes);
}
fn id(n:u8)->TraceId {format!("12345678-1234-4234-8234-{n:012}").parse().unwrap()}
#[test]
fn restart_discards_only_live_ownership_and_never_replays_waiting_work() {
    for active in [false,true] {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("units.json");
        let mut store=Store::open(&path).unwrap();
        let session=store.open_session().unwrap();
        for n in 1..=2 {store.enqueue(id(n),session.clone(),Work::QueueDrain{queue_id:"q".into()}).unwrap();}
        if active {
            store.dispatch(id(1)).unwrap();
            store.execution_started(&session,id(1),id(4)).unwrap();
        }
        drop(store);
        let mut store=Store::open(&path).unwrap();
        assert!(store.units().is_empty());
        assert!(store.session_open(&session));
        store.enqueue(id(3),session.clone(),Work::QueueDrain{queue_id:"q".into()}).unwrap();
        assert_eq!(store.ready(),vec![id(3)]);
    }
}
#[test]
fn old_unit_cannot_release_replacement() {
    let dir=tempfile::tempdir().unwrap();
    let mut store=Store::open(&dir.path().join("units.json")).unwrap();
    let session=store.open_session().unwrap();
    for n in 1..=2 {store.enqueue(id(n),session.clone(),Work::QueueDrain{queue_id:"q".into()}).unwrap();}
    store.dispatch(id(1)).unwrap();
    store.retire(&session,id(1)).unwrap();
    store.dispatch(id(2)).unwrap();
    assert!(store.retire(&session,id(1)).is_err());
    assert_eq!(store.active(&session),Some(id(2)));
}
#[test]
fn invalid_storage_is_not_reset_and_persistence_loss_blocks_dispatch() {
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("units.json");
    fs::write(&path,b"bad").unwrap();assert!(Store::open(&path).is_err());assert_eq!(fs::read(&path).unwrap(),b"bad");
    fs::remove_file(&path).unwrap();let mut store=Store::open(&path).unwrap();let session=if store.data.sessions.is_empty(){store.open_session().unwrap()}else{store.test_session()};
    fs::remove_file(&path).unwrap();fs::create_dir(&path).unwrap();
    assert!(store.enqueue(id(1),session.clone(),Work::QueueDrain{queue_id:"collection".into()}).is_err());assert!(store.ready().is_empty());
    assert!(store.enqueue(id(2),"other".into(),Work::QueueDrain{queue_id:"collection".into()}).is_err());
}

#[test]
fn admission_identity_survives_settlement_and_restart_without_reenqueue() {
 let directory=tempfile::tempdir().unwrap();let path=directory.path().join("units.json");let mut store=Store::open(&path).unwrap();let session=store.open_session().unwrap();
 let invocation:Invocation=serde_json::from_value(serde_json::json!({"endpoint":{"command":"/bin/true","args":[]},"cwd":null,"payload":{"protocol":"mrc-component","version":1,"trace_id":id(90),"operation":"run","input":{},"config":{}}})).unwrap();
 let work=Work::Invocation{invocation,mailbox:false,children:false};
 store.enqueue(id(90),session.clone(),work.clone()).unwrap();store.withdraw(&session,id(90)).unwrap();
 drop(store);let mut store=Store::open(&path).unwrap();assert!(store.admission(id(90)).unwrap().is_some());
 store.enqueue(id(90),session.clone(),work.clone()).unwrap();assert!(store.units().is_empty());
 let mut changed=work;if let Work::Invocation{invocation,..}=&mut changed{invocation.payload["input"]=serde_json::json!({"prompt":"different"});}
 assert!(store.enqueue(id(90),session,changed).is_err());assert!(store.units().is_empty());
}
