//! Regression coverage for delivery uncertainty and detached-owner accounting.
use super::*;
use crate::{bridge::{Config, Gateway}, client, native_fixture::Listener};
use std::time::Duration;
use tokio::{io::{AsyncWriteExt, BufReader, DuplexStream}, sync::{mpsc, watch}};

fn frame() -> Value {
    json!({"id":uuid::Uuid::new_v4().to_string(),"request":{"operation":"runtime_submit_goal","prompt":"fixture"}})
}
fn receipt(recovery: &Recovery, path: &Path, frame: &Value) -> PathBuf {
    let name = key(format!("{}\0{}", path.display(), frame["id"].as_str().unwrap()).as_bytes());
    recovery.directory.join(format!("call-{name}.json"))
}
async fn next(peer: &mut BufReader<DuplexStream>) -> Value {
    tokio::time::timeout(Duration::from_secs(2), session::read(peer)).await.unwrap().unwrap()
}
async fn command(peer: &mut BufReader<DuplexStream>, gateway: &Gateway, value: Value) {
    let mut value = value;
    value["epoch"] = json!(gateway.epoch);
    client::write(peer.get_mut(), &value).await.unwrap();
}
fn connect(gateway: Arc<Gateway>) -> (BufReader<DuplexStream>, tokio::task::JoinHandle<()>) {
    let (phone, socket) = tokio::io::duplex(128 * 1024);
    let (read, mut write) = tokio::io::split(socket);
    let task = tokio::spawn(async move {
        gateway.connect(&mut BufReader::new(read), &mut write, &CancellationToken::new()).await.unwrap();
    });
    (BufReader::new(phone), task)
}

#[tokio::test]
async fn delivery_intent_precedes_bytes_and_survives_lost_reply_and_restart() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("native");
    let mut listener = Listener::bind(&path).unwrap();
    let recovery = Recovery::open(temp.path().join("state")).unwrap();
    let request = frame();
    let file = receipt(&recovery, &path, &request);
    let owner = tokio::spawn(recovery.clone().call(path.clone(), request.clone()));
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = BufReader::new(socket);
    assert_eq!(session::read(&mut socket).await.unwrap(), request);
    // The peer has the request but has not replied: the marker is already durable.
    let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["forwarded"], true);
    drop(socket);
    assert!(owner.await.unwrap().unwrap_err().forwarded);
    drop(listener);
    let error = recovery.clone().call(path.clone(), request.clone()).await.unwrap_err();
    assert_eq!(error.code, "route_unavailable");
    assert!(error.forwarded);
    drop(recovery);
    let recovery = Recovery::open(temp.path().join("state")).unwrap();
    assert!(recovery.clone().call(path, request).await.unwrap_err().forwarded);
}

#[tokio::test]
async fn crash_after_write_ahead_intent_does_not_require_an_error_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("native");
    let mut listener = Listener::bind(&path).unwrap();
    let recovery = Recovery::open(temp.path().join("state")).unwrap();
    let request = frame();
    let owner = tokio::spawn(recovery.clone().call(path.clone(), request.clone()));
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = BufReader::new(socket);
    session::read(&mut socket).await.unwrap();
    // Interrupt without allowing the owner to observe or save a transport error.
    owner.abort();
    assert!(owner.await.unwrap_err().is_cancelled());
    drop(socket);
    drop(listener);
    drop(recovery);
    let recovery = Recovery::open(temp.path().join("state")).unwrap();
    assert!(recovery.call(path, request).await.unwrap_err().forwarded);
}

#[tokio::test]
async fn known_non_delivery_stays_known_but_legacy_or_corrupt_receipts_do_not() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("absent");
    let recovery = Recovery::open(temp.path().join("state")).unwrap();
    let request = frame();
    for _ in 0..2 {
        let error = recovery.clone().call(path.clone(), request.clone()).await.unwrap_err();
        assert_eq!(error.code, "route_unavailable");
        assert!(!error.forwarded);
    }
    let file = receipt(&recovery, &path, &request);
    atomic(&file, &json!({"frame":request})).unwrap();
    assert!(recovery.clone().call(path.clone(), request.clone()).await.unwrap_err().forwarded);
    fs::write(file, b"{").unwrap();
    let error = recovery.call(path, request).await.unwrap_err();
    assert_eq!(error.code, "recovery_storage_unavailable");
    assert!(error.forwarded);
}

#[tokio::test]
async fn later_native_rejection_retains_previous_uncertainty_and_native_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("native");
    let mut listener = Listener::bind(&path).unwrap();
    let recovery = Recovery::open(temp.path().join("state")).unwrap();
    let request = frame();
    atomic(&receipt(&recovery, &path, &request), &json!({"frame":request,"forwarded":true})).unwrap();
    let rejection = json!({"failure":{"code":"fixture_rejected","uncertain":false},"process":{"exit_code":1}});
    let expected = rejection.clone();
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        session::read(&mut socket).await.unwrap();
        client::write(socket.get_mut(), &rejection).await.unwrap();
    });
    let error = recovery.call(path, request).await.unwrap_err();
    assert_eq!(error.code, "submission_outcome_unresolved");
    assert!(error.forwarded);
    assert_eq!(error.native_reply, Some(expected));
    peer.await.unwrap();
}

#[tokio::test]
async fn permanent_subscription_errors_are_returned_without_closing_the_phone_session() {
    let temp = tempfile::tempdir().unwrap();
    let gateway = Arc::new(Gateway::new(Config {
        bind:"127.0.0.1:0".into(), key_phrase_file:temp.path().join("unused"),
        routes:BTreeMap::from([("invoke".into(),temp.path().join("absent"))]), state_directory:Some(temp.path().join("state")), output_replay:false,
    }).unwrap());
    let (mut phone, task) = connect(gateway.clone());
    let id = uuid::Uuid::new_v4().to_string();
    command(&mut phone, &gateway, json!({"id":id,"op":"subscribe","session_id":"session","receiver_id":uuid::Uuid::new_v4().to_string()})).await;
    let error = next(&mut phone).await;
    assert_eq!(error["type"], "error");
    assert_eq!(error["code"], "host_route_missing");
    command(&mut phone, &gateway, json!({"id":uuid::Uuid::new_v4().to_string(),"op":"subscribe","session_id":"session","receiver_id":"invalid"})).await;
    assert_eq!(next(&mut phone).await["code"], "receiver_invalid");
    command(&mut phone, &gateway, json!({"id":uuid::Uuid::new_v4().to_string(),"op":"ping"})).await;
    assert_eq!(next(&mut phone).await["type"], "pong");
    phone.get_mut().shutdown().await.unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn fatal_collector_causes_are_preserved_before_and_after_ready() {
    let temp = tempfile::tempdir().unwrap();
    for ready in [false, true] {
        let feed = Arc::new(Feed::open(temp.path().join(ready.to_string())).unwrap());
        if ready { feed.state.send_replace(json!({"type":"ready"})); }
        else { feed.state.send_replace(json!({"type":"recovering","fatal":true,"code":"native_json_invalid"})); }
        let (control, mut controls) = mpsc::channel(4);
        let (events, _) = mpsc::channel(4);
        let (_ack, ack) = watch::channel(0);
        let owner = tokio::spawn(session::follow(feed.clone(), uuid::Uuid::new_v4().to_string().parse().unwrap(), 0, events, control, ack));
        if ready {
            assert_eq!(controls.recv().await.unwrap()["type"], "ready");
            feed.state.send_replace(json!({"type":"recovering","fatal":true,"code":"native_json_invalid"}));
        }
        let error = tokio::time::timeout(Duration::from_secs(2), owner).await.unwrap().unwrap().unwrap_err();
        assert_eq!(error.code, "native_json_invalid");
    }
}

#[tokio::test]
async fn detached_calls_keep_capacity_across_stop_and_reconnect_until_native_settlement() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("native");
    let mut listener = Listener::bind(&path).unwrap();
    let gateway = Arc::new(Gateway::new(Config {
        bind:"127.0.0.1:0".into(), key_phrase_file:temp.path().join("unused"),
        routes:BTreeMap::from([("invoke".into(),path)]), state_directory:Some(temp.path().join("state")), output_replay:false,
    }).unwrap());
    let reserved: Vec<_> = (0..MAX_NATIVE_OWNERS-1).map(|_|gateway.recovery.native_permit().unwrap()).collect();
    let (mut phone, task) = connect(gateway.clone());
    let id = uuid::Uuid::new_v4().to_string();
    command(&mut phone, &gateway, json!({"id":id,"op":"call","route":"invoke","frame":{"query":1}})).await;
    let (socket, _) = listener.accept().await.unwrap();
    let mut native = BufReader::new(socket);
    session::read(&mut native).await.unwrap();
    // A local channel rejection also cannot reject an older recovery attempt.
    command(&mut phone, &gateway, json!({"id":id,"op":"call","route":"invoke","frame":frame()})).await;
    let error = next(&mut phone).await;
    assert_eq!(error["code"], "channel_unavailable");
    assert_eq!(error["forwarded"], true);
    let error = gateway.recovery.clone().call(temp.path().join("native"), frame()).await.unwrap_err();
    assert_eq!(error.code, "native_capacity_unavailable");
    assert!(error.forwarded);
    command(&mut phone, &gateway, json!({"id":uuid::Uuid::new_v4().to_string(),"op":"stop","stream_id":id})).await;
    assert_eq!(next(&mut phone).await["type"], "stopped");
    assert_eq!(gateway.recovery.native_calls.available_permits(), 0);
    // Stopping the waiter cannot admit another native owner.
    command(&mut phone, &gateway, json!({"id":uuid::Uuid::new_v4().to_string(),"op":"call","route":"invoke","frame":{"query":2}})).await;
    assert_eq!(next(&mut phone).await["code"], "native_capacity_unavailable");
    phone.get_mut().shutdown().await.unwrap();
    task.await.unwrap();
    let (mut phone, task) = connect(gateway.clone());
    command(&mut phone, &gateway, json!({"id":uuid::Uuid::new_v4().to_string(),"op":"call","route":"invoke","frame":{"query":3}})).await;
    assert_eq!(next(&mut phone).await["code"], "native_capacity_unavailable");
    client::write(native.get_mut(), &json!({"completed":true})).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while gateway.recovery.native_calls.available_permits() == 0 { tokio::task::yield_now().await; }
    }).await.unwrap();
    assert_eq!(gateway.recovery.native_calls.available_permits(), 1);
    phone.get_mut().shutdown().await.unwrap();
    task.await.unwrap();
    drop(reserved);
    assert_eq!(gateway.recovery.native_calls.available_permits(), MAX_NATIVE_OWNERS);
}

#[tokio::test]
async fn offline_collectors_are_bounded_shared_and_release_capacity_only_when_stopped() {
    for code in ["host_route_missing", "session_invalid", "native_json_invalid", "native_frame_invalid", "recovery_storage_unavailable", "invalid_request"] {
        assert!(!crate::watch::recoverable(code), "{code}");
    }
    for code in ["route_unavailable", "native_connection_closed", "native_read_failed", "output_attach_timeout", "output_closed"] {
        assert!(crate::watch::recoverable(code), "{code}");
    }
    let temp = tempfile::tempdir().unwrap();
    let recovery = Recovery::open(temp.path().join("state")).unwrap();
    let reserved = recovery.collectors.clone().try_acquire_many_owned((MAX_COLLECTORS-1) as u32).unwrap();
    let routes = BTreeMap::from([("host".into(),temp.path().join("absent-host")),("broker".into(),temp.path().join("absent-broker"))]);
    let client = uuid::Uuid::new_v4().to_string();
    let feed = recovery.feed(&routes,"first",&client).unwrap();
    assert!(Arc::ptr_eq(&feed,&recovery.feed(&routes,"first",&client).unwrap()));
    assert_eq!(recovery.feed(&routes,"second",&client).err().unwrap().code,"collector_capacity_unavailable");
    recovery.forget_feed("first",&client);
    assert_eq!(recovery.feed(&routes,"first",&client).err().unwrap().code,"collector_stopping");
    tokio::time::timeout(Duration::from_secs(2), async {
        while recovery.collectors.available_permits() == 0 { tokio::task::yield_now().await; }
    }).await.unwrap();
    assert_eq!(recovery.collectors.available_permits(),1);
    let next = recovery.feed(&routes,"second",&client).unwrap();
    next.stop.cancel();
    tokio::time::timeout(Duration::from_secs(2), async {
        while recovery.collectors.available_permits() == 0 { tokio::task::yield_now().await; }
    }).await.unwrap();
    drop(reserved);
}
