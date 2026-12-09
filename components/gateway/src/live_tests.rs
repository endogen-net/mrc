use crate::{
    bridge::{Config, Gateway},
    client,
    native_fixture::Listener,
    recovery, session,
};
use mrc_wire_broker::broker;
use mrc_wire_host::host;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream},
    sync::mpsc,
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

struct Fixture {
    directory: tempfile::TempDir,
    gateway: Arc<Gateway>,
    receiver: String,
    target: String,
    sockets: mpsc::Receiver<Box<dyn session::NativeIo>>,
    tasks: Vec<JoinHandle<()>>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.gateway.recovery.forget_feed("session", &self.receiver);
        for task in &self.tasks {
            task.abort();
        }
    }
}
impl Fixture {
    fn new(replay: Option<bool>) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let hp = directory.path().join("host");
        let bp = directory.path().join("broker");
        let mut host = Listener::bind(&hp).unwrap();
        let mut broker = Listener::bind(&bp).unwrap();
        let host_task = tokio::spawn(async move {
            loop {
                let (socket, _) = host.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let request: host::Request =
                    serde_json::from_value(session::read(&mut socket).await.unwrap()).unwrap();
                assert!(matches!(
                    request.command,
                    host::Command::SessionExecution { .. }
                ));
                client::write(
                    socket.get_mut(),
                    &host::Response {
                        protocol: host::HostProtocol::MrcHost,
                        version: host::VERSION,
                        request_id: request.request_id,
                        trace_id: request.trace_id,
                        report_id: None,
                        reply: host::Reply::SessionExecution {
                            session_id: "session".into(),
                            unit_id: None,
                            interactions: vec![],
                            control_target: None,
                        },
                    },
                )
                .await
                .unwrap();
            }
        });
        let (attached, sockets) = mpsc::channel(8);
        let broker_task = tokio::spawn(async move {
            loop {
                let (socket, _) = broker.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let request: broker::Request =
                    serde_json::from_value(session::read(&mut socket).await.unwrap()).unwrap();
                let mut attach = false;
                let reply = match request.command {
                    broker::Command::Open { target_id } => broker::Reply::Opened {
                        target_id,
                        socket_path: "/tmp/fixture".into(),
                    },
                    broker::Command::Attach { target_id } => {
                        attach = true;
                        broker::Reply::Attached { target_id }
                    }
                    broker::Command::Register { target_id, .. } => broker::Reply::Registered {
                        target_id,
                        socket_path: "/tmp/fixture".into(),
                        reference: host::RegistrationRef {
                            socket_path: "/tmp/fixture".into(),
                            presence_id: client::trace(),
                            registration_id: client::trace(),
                        },
                    },
                    _ => panic!("Unexpected Broker operation"),
                };
                client::write(
                    socket.get_mut(),
                    &broker::Response {
                        protocol: broker::Protocol::MrcBroker,
                        version: broker::VERSION,
                        request_id: request.request_id,
                        report_id: None,
                        reply,
                    },
                )
                .await
                .unwrap();
                if attach {
                    attached.send(socket.into_inner()).await.unwrap();
                }
            }
        });
        // Deserialization without this option exercises deployed old configurations.
        let mut config = json!({"bind":"127.0.0.1:0","key_phrase_file":directory.path().join("phrase"),
            "state_directory":directory.path().join("state"),"routes":{"host":hp,"broker":bp}});
        if let Some(replay) = replay {
            config["output_replay"] = json!(replay);
        }
        let gateway = Arc::new(Gateway::new(serde_json::from_value(config).unwrap()).unwrap());
        let receiver = uuid::Uuid::new_v4().to_string();
        let target = crate::watch::receiver(&receiver, "session");
        Self {
            directory,
            gateway,
            receiver,
            target,
            sockets,
            tasks: vec![host_task, broker_task],
        }
    }
    fn connect(&mut self) -> BufReader<DuplexStream> {
        let (phone, socket) = tokio::io::duplex(128 * 1024);
        let gateway = self.gateway.clone();
        self.tasks.push(tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(socket);
            gateway
                .connect(
                    &mut BufReader::new(read),
                    &mut write,
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
        }));
        BufReader::new(phone)
    }
    async fn subscribe(&self, phone: &mut BufReader<DuplexStream>, cursor: u64) -> Value {
        let id = client::trace();
        self.send(phone, json!({"id":id,"op":"subscribe","session_id":"session","receiver_id":self.receiver,"cursor":cursor})).await;
        let ready = next(phone).await;
        assert_eq!(ready["type"], "ready", "{ready}");
        ready
    }
    async fn send(&self, phone: &mut BufReader<DuplexStream>, mut value: Value) {
        value["epoch"] = json!(self.gateway.epoch);
        client::write(phone.get_mut(), &value).await.unwrap();
    }
    fn record(&self, n: u64) -> Value {
        json!({"protocol":"mrc-output","version":2,"target_id":self.target,"trace_id":client::trace(),
            "timestamp_ms":1,"component":"mrc-run","instance_id":"fixture","kind":"text",
            "surface":"answer","values":{"":{"text":format!("answer {n}")}}})
    }
    fn seed(&self) -> (std::path::PathBuf, u64) {
        let name = recovery::key(format!("{}\0session", self.receiver).as_bytes());
        let path = self
            .directory
            .path()
            .join("state")
            .join(format!("feed-{name}"));
        let end = recovery::Log::open(path.clone())
            .unwrap()
            .append(&self.record(0))
            .unwrap();
        (path, end)
    }
    async fn socket(&mut self) -> Box<dyn session::NativeIo> {
        tokio::time::timeout(Duration::from_secs(3), self.sockets.recv())
            .await
            .unwrap()
            .unwrap()
    }
}
async fn next(phone: &mut BufReader<DuplexStream>) -> Value {
    tokio::time::timeout(Duration::from_secs(3), session::read(phone))
        .await
        .unwrap()
        .unwrap()
}
async fn closed(socket: &mut Box<dyn session::NativeIo>) {
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), socket.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
}
fn files(path: &std::path::Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read(path).unwrap());
        }
    }
    found
}

#[test]
fn replay_is_an_explicit_boolean_opt_in() {
    let config =
        json!({"bind":"127.0.0.1:0","key_phrase_file":"/tmp/phrase","routes":{"host":"/tmp/host"}});
    assert!(
        !serde_json::from_value::<Config>(config.clone())
            .unwrap()
            .output_replay
    );
    let mut config = config;
    config["output_replay"] = json!(true);
    assert!(
        serde_json::from_value::<Config>(config.clone())
            .unwrap()
            .output_replay
    );
    config["output_replay"] = json!("false");
    assert!(serde_json::from_value::<Config>(config).is_err());
}

#[tokio::test]
async fn default_is_live_only_ignores_old_journals_and_keeps_credit_and_heartbeats() {
    let mut f = Fixture::new(None);
    assert!(!f.gateway.config.output_replay);
    let (old, _) = f.seed();
    // Even corrupt old output cannot break live mode: it is never opened.
    std::fs::write(old.join("obsolete.events"), b"old corrupt diagnostics").unwrap();
    let before = files(&f.directory.path().join("state"));
    let mut phone = f.connect();
    let ready = f.subscribe(&mut phone, 5000).await;
    assert_eq!(ready["cursor"], 5000);
    assert_eq!(ready["output_replay"], false);
    let mut socket = f.socket().await;
    for n in 1..=10 {
        client::write(&mut socket, &f.record(n)).await.unwrap();
    }
    for n in 1..=8 {
        let output = next(&mut phone).await;
        assert_eq!(
            output["record"]["values"][""]["text"],
            format!("answer {n}")
        );
        assert_eq!(output["cursor"], 5000 + n);
    }
    // The eight-record ACK window stays bounded; control is still independent.
    f.send(&mut phone, json!({"id":client::trace(),"op":"ping"}))
        .await;
    assert_eq!(next(&mut phone).await["type"], "pong");
    assert!(
        tokio::time::timeout(Duration::from_millis(30), session::read(&mut phone))
            .await
            .is_err()
    );
    f.send(
        &mut phone,
        json!({"id":client::trace(),"op":"ack","stream_id":ready["id"],"cursor":5008}),
    )
    .await;
    assert_eq!(next(&mut phone).await["cursor"], 5009);
    assert_eq!(next(&mut phone).await["cursor"], 5010);
    phone.get_mut().shutdown().await.unwrap();
    closed(&mut socket).await; // No disconnected Gateway collector remains.
    let mut phone = f.connect();
    f.subscribe(&mut phone, 5008).await;
    let mut socket = f.socket().await;
    assert!(
        tokio::time::timeout(Duration::from_millis(30), session::read(&mut phone))
            .await
            .is_err()
    );
    client::write(&mut socket, &f.record(11)).await.unwrap();
    let output = next(&mut phone).await;
    assert_eq!(output["record"]["values"][""]["text"], "answer 11");
    assert_eq!(output["cursor"], 5009); // Continues the phone token, not an old journal offset.
    f.send(
        &mut phone,
        json!({"id":client::trace(),"op":"stop","stream_id":output["id"]}),
    )
    .await;
    assert_eq!(next(&mut phone).await["type"], "stopped");
    closed(&mut socket).await;
    assert_eq!(files(&f.directory.path().join("state")), before);
}

#[tokio::test]
async fn explicit_replay_retains_history_and_captures_while_disconnected() {
    let mut f = Fixture::new(Some(true));
    f.seed();
    let mut phone = f.connect();
    f.subscribe(&mut phone, 0).await;
    let initial = next(&mut phone).await;
    assert_eq!(initial["record"]["values"][""]["text"], "answer 0");
    let cursor = initial["cursor"].as_u64().unwrap();
    let mut socket = f.socket().await;
    phone.get_mut().shutdown().await.unwrap();
    client::write(&mut socket, &f.record(1)).await.unwrap();
    let mut phone = f.connect();
    f.subscribe(&mut phone, cursor).await;
    let output = next(&mut phone).await;
    assert_eq!(output["record"]["values"][""]["text"], "answer 1");
    assert!(output["cursor"].as_u64().unwrap() > cursor);
    assert!(
        f.sockets.try_recv().is_err(),
        "Replay reuses the detached collector"
    );
}

#[tokio::test]
async fn live_native_recovery_preserves_session_and_rejects_invalid_ack() {
    let mut f = Fixture::new(Some(false));
    let mut phone = f.connect();
    let ready = f.subscribe(&mut phone, 0).await;
    drop(f.socket().await);
    let state = next(&mut phone).await;
    assert_eq!(state["type"], "stream_state");
    assert_eq!(state["live"], false);
    let mut socket = f.socket().await;
    assert_eq!(next(&mut phone).await["live"], true);
    client::write(&mut socket, &f.record(1)).await.unwrap();
    assert_eq!(next(&mut phone).await["cursor"], 1);
    f.send(
        &mut phone,
        json!({"id":client::trace(),"op":"ack","stream_id":ready["id"],"cursor":2}),
    )
    .await;
    assert_eq!(next(&mut phone).await["code"], "output_ack_invalid");
    closed(&mut socket).await;
    f.send(&mut phone, json!({"id":client::trace(),"op":"ping"}))
        .await;
    assert_eq!(next(&mut phone).await["type"], "pong");
    assert_eq!(files(&f.directory.path().join("state")).len(), 1); // owner.lock only
}
