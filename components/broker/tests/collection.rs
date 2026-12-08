//! Real-socket coverage of opt-in collection, independent of Host and live clients.
use base64::Engine;
use protocol::interfaces::broker::{self, Command, Reply, Request, Response};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::{Child, Command as Process},
};

const TARGET: &str = "collected";

// Real Host wire fixture: track live generations so replacing an advertisement
// must withdraw the old one without withdrawing unrelated endpoints.
async fn registration_host(path: &Path) -> (
    tokio::task::JoinHandle<()>,
    std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, protocol::interfaces::host::RegistrationRef>>>,
) {
    use protocol::interfaces::host;
    let listener = tokio::net::UnixListener::bind(path).unwrap();
    let registrations = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::<String, host::RegistrationRef>::new()));
    let live = registrations.clone();
    let server = tokio::spawn(async move {
        let mut connections = std::collections::BTreeMap::<protocol::TraceId, tokio::task::JoinHandle<()>>::new();
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut bytes = Vec::new();
            reader.read_until(b'\n', &mut bytes).await.unwrap();
            let request: host::Request = protocol::codec::decode(&bytes, host::MAX_REQUEST).unwrap();
            let reply = match &request.command {
                host::Command::AcquirePresence {} => host::Reply::Presence {
                    presence_id: uuid::Uuid::new_v4().to_string().parse().unwrap(),
                },
                host::Command::Register { presence_id, registration } => {
                    assert!(connections.contains_key(presence_id));
                    let reference = host::RegistrationRef {
                        presence_id: *presence_id,
                        registration_id: request.trace_id,
                        socket_path: registration.target.socket_path.clone(),
                    };
                    let mut live = live.lock().unwrap();
                    if live.get(&reference.socket_path).is_some_and(|old|old.presence_id != *presence_id) {
                        host::Reply::Error { code:protocol::message::ErrorCode::Conflict, uncertain:false }
                    } else {
                        live.insert(reference.socket_path.clone(), reference.clone());
                        host::Reply::Registered { reference }
                    }
                }
                host::Command::Unregister { reference } => {
                    let mut live = live.lock().unwrap();
                    if live.get(&reference.socket_path) == Some(reference) {
                        live.remove(&reference.socket_path);
                    }
                    host::Reply::Unregistered {}
                }
                host::Command::ReleasePresence { presence_id } => {
                    live.lock().unwrap().retain(|_, r| r.presence_id != *presence_id);
                    if let Some(worker) = connections.remove(presence_id) { worker.abort(); }
                    host::Reply::PresenceReleased {}
                }
                _ => panic!("unexpected Host command"),
            };
            let acquired = match &reply { host::Reply::Presence { presence_id } => Some(*presence_id), _ => None };
            let response = host::Response {
                request_id: request.request_id,
                report_id: matches!(&reply, host::Reply::Error { .. }).then(||uuid::Uuid::new_v4().to_string()),
                protocol: host::HostProtocol::MrcHost, version: host::VERSION,
                trace_id: request.trace_id, reply,
            };
            let mut bytes = protocol::codec::encode(&response, host::MAX_RESPONSE).unwrap();
            bytes.push(b'\n');
            reader.get_mut().write_all(&bytes).await.unwrap();
            if let Some(id) = acquired {
                let live = live.clone();
                connections.insert(id, tokio::spawn(async move {
                    use tokio::io::AsyncReadExt;
                    let _ = reader.read(&mut [0]).await;
                    live.lock().unwrap().retain(|_, r|r.presence_id != id);
                }));
            }
        }
    });
    (server, registrations)
}

fn advertisement(target_id: &str, path: &Path) -> Command {
    Command::Register {
        target_id: target_id.into(), host_socket: path.to_str().unwrap().into(),
        select: protocol::output::Selection {
            kinds: vec![protocol::output::Kind::Data], ..Default::default()
        },
        scope: protocol::interfaces::host::Scope::All,
    }
}

#[tokio::test]
async fn explicit_host_replacement_preserves_endpoint_collection_and_other_advertisements() {
    for alias in [false, true] {
        for shared_presence in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join("broker");
            let old_path = root.path().join("old.sock");
            let new_path = root.path().join("new.sock");
            let (old_server, old_live) = registration_host(&old_path).await;
            let (new_server, new_live) = if alias {
                std::os::unix::fs::symlink(&old_path, &new_path).unwrap();
                (None, old_live.clone())
            } else {
                let (server, live) = registration_host(&new_path).await;
                (Some(server), live)
            };
            let mut child = start(&directory).await;
            let path = open(&directory).await;
            let collection = enable(&directory, 4096).await;
            let mut producer = UnixStream::connect(&path).await.unwrap();
            producer.write_all(&record(0)).await.unwrap();
            observed(&directory, 1).await;
            assert!(matches!(request(&directory, advertisement(TARGET, &old_path)).await, Reply::Registered { .. }));
            if shared_presence {
                assert!(matches!(request(&directory, Command::Open { target_id: "other".into() }).await, Reply::Opened { .. }));
                assert!(matches!(request(&directory, advertisement("other", &old_path)).await, Reply::Registered { .. }));
            }
            assert!(matches!(request(&directory, advertisement(TARGET, &new_path)).await,
                Reply::Registered { socket_path, .. } if socket_path == path));
            assert!(new_live.lock().unwrap().contains_key(&path));
            if !alias { assert!(!old_live.lock().unwrap().contains_key(&path)); }
            let other_count = old_live.lock().unwrap().keys().filter(|p|p.ends_with("out-other.sock")).count();
            assert_eq!(other_count, usize::from(shared_presence));
            let (data, _, info) = bytes(request(&directory, read(&collection, 0, 65536, 0)).await);
            assert_eq!(data, record(0));
            assert_eq!(info.collection_id, collection);
            child.kill().await.unwrap();
            child.wait().await.unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while new_live.lock().unwrap().contains_key(&path) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }).await.unwrap();
            let mut child = start(&directory).await;
            match request(&directory, Command::Inspect { target_id: TARGET.into() }).await {
                Reply::Endpoint { endpoint } => assert_eq!(endpoint.advertisement.unwrap().host_socket, new_path.to_str().unwrap()),
                _ => panic!("replacement not retained after restart"),
            }
            assert!(matches!(request(&directory, advertisement(TARGET, &new_path)).await, Reply::Registered { .. }));
            child.kill().await.unwrap();
            child.wait().await.unwrap();
            old_server.abort();
            if let Some(server) = new_server { server.abort(); }
        }
    }
}

#[tokio::test]
async fn unavailable_previous_host_does_not_veto_explicit_replacement() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let old_path = root.path().join("old.sock");
    let new_path = root.path().join("new.sock");
    let (old_server, _) = registration_host(&old_path).await;
    let (new_server, live) = registration_host(&new_path).await;
    let mut child = start(&directory).await;
    let path = open(&directory).await;
    assert!(matches!(request(&directory, advertisement(TARGET, &old_path)).await, Reply::Registered { .. }));
    std::fs::remove_file(&old_path).unwrap();
    assert!(matches!(request(&directory, advertisement(TARGET, &new_path)).await, Reply::Registered { .. }));
    assert!(live.lock().unwrap().contains_key(&path));
    // A requested unavailable destination must fail, not fall back to the old one.
    let missing = root.path().join("missing.sock");
    error(request(&directory, advertisement(TARGET, &missing)).await, "registration_unavailable");
    assert!(!live.lock().unwrap().contains_key(&path));
    match request(&directory, Command::Inspect { target_id: TARGET.into() }).await {
        Reply::Endpoint { endpoint } => assert_eq!(endpoint.advertisement.unwrap().host_socket, missing.to_str().unwrap()),
        _ => panic!("requested configuration was not retained"),
    }
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    old_server.abort();
    new_server.abort();
}

#[tokio::test]
async fn receiver_count_does_not_limit_open_register_delete_or_restart() {
    use protocol::interfaces::host;
    use tokio::net::UnixListener;

    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let mut child = start(&directory).await;
    let ids: Vec<String> = (0..160).map(|i| format!("receiver-{i:03}")).collect();
    for id in &ids {
        assert!(matches!(
            request(&directory, Command::Open { target_id: id.clone() }).await,
            Reply::Opened { target_id, .. } if target_id == *id
        ));
    }
    assert!(matches!(request(&directory, Command::List {}).await,
        Reply::Targets { target_ids } if target_ids == ids));

    // Deleting an already absent receiver must not require a free slot either.
    assert!(matches!(
        request(
            &directory,
            Command::Delete {
                target_id: "absent".into(),
                expected_collection: None,
            }
        )
        .await,
        Reply::Deleted { .. }
    ));

    // Exercise the separate registration admission path with a real Host wire fixture.
    let host_path = root.path().join("host.sock");
    let listener = UnixListener::bind(&host_path).unwrap();
    let server = tokio::spawn(async move {
        let presence_id = uuid::Uuid::new_v4().to_string().parse().unwrap();
        let mut presence_connection = None;
        let mut registered = false;
        let mut unregistered = false;
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut bytes = Vec::new();
            reader.read_until(b'\n', &mut bytes).await.unwrap();
            let request: host::Request =
                protocol::codec::decode(&bytes, host::MAX_REQUEST).unwrap();
            let reply = match &request.command {
                host::Command::AcquirePresence {} => host::Reply::Presence { presence_id },
                host::Command::Register { registration, .. } => {
                    registered = true;
                    host::Reply::Registered {
                        reference: host::RegistrationRef {
                            presence_id,
                            registration_id: request.trace_id,
                            socket_path: registration.target.socket_path.clone(),
                        },
                    }
                }
                host::Command::Unregister { .. } => {
                    unregistered = true;
                    host::Reply::Unregistered {}
                }
                host::Command::ReleasePresence { .. } => host::Reply::PresenceReleased {},
                _ => panic!("unexpected Host command"),
            };
            let response = host::Response {
                request_id: request.request_id,
                report_id: None,
                protocol: host::HostProtocol::MrcHost,
                version: host::VERSION,
                trace_id: request.trace_id,
                reply,
            };
            let mut bytes = protocol::codec::encode(&response, host::MAX_RESPONSE).unwrap();
            bytes.push(b'\n');
            reader.get_mut().write_all(&bytes).await.unwrap();
            match request.command {
                host::Command::AcquirePresence {} => presence_connection = Some(reader),
                host::Command::ReleasePresence { .. } => {
                    assert!(registered && unregistered);
                    assert!(presence_connection.is_some());
                    break;
                }
                _ => {}
            }
        }
    });
    let registered_path = match request(
        &directory,
        Command::Register {
            target_id: "registered".into(),
            host_socket: host_path.to_str().unwrap().into(),
            select: protocol::output::Selection {
                kinds: vec![protocol::output::Kind::Data],
                ..Default::default()
            },
            scope: host::Scope::All,
        },
    )
    .await
    {
        Reply::Registered { socket_path, .. } => socket_path,
        _ => panic!("registration failed beyond former receiver cap"),
    };
    assert!(matches!(
        request(
            &directory,
            Command::Delete {
                target_id: "registered".into(),
                expected_collection: None,
            }
        )
        .await,
        Reply::Deleted { .. }
    ));
    assert!(!Path::new(&registered_path).exists());
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();

    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let mut child = start(&directory).await;
    assert!(matches!(request(&directory, Command::List {}).await,
        Reply::Targets { target_ids } if target_ids == ids));
    for id in &ids {
        match request(
            &directory,
            Command::Inspect {
                target_id: id.clone(),
            },
        )
        .await
        {
            Reply::Endpoint { endpoint } => assert!(endpoint.ingress_ready),
            _ => panic!("receiver not restored"),
        }
    }
    // Collection reads still work with more than 128 receiver definitions.
    open(&directory).await;
    let collection = enable(&directory, 4096).await;
    let mut producer = UnixStream::connect(open(&directory).await).await.unwrap();
    producer.write_all(&record(0)).await.unwrap();
    observed(&directory, 1).await;
    assert_eq!(
        bytes(request(&directory, read(&collection, 0, 4096, 0)).await).0,
        record(0)
    );
    for id in &ids {
        assert!(matches!(
            request(
                &directory,
                Command::Delete {
                    target_id: id.clone(),
                    expected_collection: None,
                }
            )
            .await,
            Reply::Deleted { .. }
        ));
    }
    assert!(matches!(request(&directory, Command::List {}).await,
        Reply::Targets { target_ids } if target_ids == vec![TARGET]));
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

fn record(index: usize) -> Vec<u8> {
    format!(
        "{}\n",
        serde_json::json!({
            "protocol":"mrc-output","version":2,
            "trace_id":"12345678-1234-4234-8234-123456789abc",
            "timestamp_ms":1,"target_id":TARGET,"component":"fixture",
            "instance_id":"instance","kind":"diagnostic","surface":"diagnostic",
            "values":{"":{"index":index}}
        })
    )
    .into_bytes()
}
async fn start(directory: &Path) -> Child {
    let child = Process::new(env!("CARGO_BIN_EXE_mrc-broker"))
        .arg("--directory")
        .arg(directory)
        .env_remove("MRC_ERROR_SOCKET")
        .env_remove("MRC_EMERGENCY_RECEIVER")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if UnixStream::connect(directory.join("control.sock"))
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Broker startup");
    child
}
async fn exchange(directory: &Path, command: Command) -> (Reply, BufReader<UnixStream>) {
    let request = Request {
        request_id: uuid::Uuid::new_v4().to_string().parse().unwrap(),
        protocol: broker::Protocol::MrcBroker,
        version: broker::VERSION,
        command,
    };
    let mut bytes = protocol::codec::encode(&request, broker::MAX_CONTROL).unwrap();
    bytes.push(b'\n');
    let mut reader = BufReader::new(
        UnixStream::connect(directory.join("control.sock"))
            .await
            .unwrap(),
    );
    reader.get_mut().write_all(&bytes).await.unwrap();
    let mut line = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), reader.read_until(b'\n', &mut line))
        .await
        .unwrap()
        .unwrap();
    let response: Response = protocol::codec::decode(&line, broker::MAX_RESPONSE).unwrap();
    assert_eq!(response.request_id, request.request_id);
    (response.reply, reader)
}
async fn request(directory: &Path, command: Command) -> Reply {
    exchange(directory, command).await.0
}
async fn open(directory: &Path) -> String {
    match request(
        directory,
        Command::Open {
            target_id: TARGET.into(),
        },
    )
    .await
    {
        Reply::Opened { socket_path, .. } => socket_path,
        _ => panic!("open failed"),
    }
}
async fn enable(directory: &Path, max_bytes: u64) -> protocol::TraceId {
    match request(
        directory,
        Command::ConfigureCollection {
            target_id: TARGET.into(),
            enabled: true,
            max_bytes,
        },
    )
    .await
    {
        Reply::CollectionConfigured {
            collection: Some(info),
            ..
        } => info.collection_id,
        _ => panic!("enable failed"),
    }
}
fn read(id: &protocol::TraceId, offset: u64, max_bytes: u32, wait_ms: u32) -> Command {
    Command::ReadCollection {
        target_id: TARGET.into(),
        collection_id: id.clone(),
        offset,
        max_bytes,
        wait_ms,
    }
}
async fn observed(directory: &Path, expected: u64) -> broker::CollectionInfo {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Reply::Endpoint { endpoint } = request(
                directory,
                Command::Inspect {
                    target_id: TARGET.into(),
                },
            )
            .await
            {
                if let Some(info) = endpoint.collection {
                    if info.observed_records == expected {
                        break info;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("producer records ingested")
}
fn bytes(reply: Reply) -> (Vec<u8>, u64, broker::CollectionInfo) {
    match reply {
        Reply::CollectionRead {
            data_base64,
            next_offset,
            collection,
            ..
        } => (
            base64::engine::general_purpose::STANDARD
                .decode(data_base64)
                .unwrap(),
            next_offset,
            collection,
        ),
        _ => panic!("read failed"),
    }
}
fn error(reply: Reply, expected: &str) {
    assert!(matches!(reply, Reply::Error{code,effects_uncertain:false} if code==expected));
}

#[tokio::test]
async fn defaults_off_collects_without_subscribers_and_live_attach_does_not_replay() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let mut child = start(&directory).await;
    let path = open(&directory).await;
    if let Reply::Endpoint { endpoint } = request(
        &directory,
        Command::Inspect {
            target_id: TARGET.into(),
        },
    )
    .await
    {
        assert!(endpoint.collection.is_none());
    } else {
        panic!("inspect");
    }
    let (_, mut before) = exchange(
        &directory,
        Command::Attach {
            target_id: TARGET.into(),
        },
    )
    .await;
    let mut producer = UnixStream::connect(path).await.unwrap();
    producer.write_all(&record(99)).await.unwrap();
    let mut before_line = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(2),
        before.read_until(b'\n', &mut before_line),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(before_line, record(99));
    drop(before);
    let id = enable(&directory, 4096).await;
    producer.write_all(&record(0)).await.unwrap();
    observed(&directory, 1).await;
    let (data, next, info) = bytes(request(&directory, read(&id, 0, 65536, 0)).await);
    assert_eq!(data, record(0));
    assert_eq!(info.dropped_records, 0);
    let (reply, mut live) = exchange(
        &directory,
        Command::Attach {
            target_id: TARGET.into(),
        },
    )
    .await;
    assert!(matches!(reply, Reply::Attached { .. }));
    let mut line = Vec::new();
    assert!(
        tokio::time::timeout(Duration::from_millis(30), live.read_until(b'\n', &mut line))
            .await
            .is_err()
    );
    producer.write_all(&record(1)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), live.read_until(b'\n', &mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(line, record(1));
    observed(&directory, 2).await;
    let (data, _, _) = bytes(request(&directory, read(&id, next, 65536, 0)).await);
    assert_eq!(data, record(1));
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

#[tokio::test]
async fn byte_cursors_reconstruct_originals_and_limit_reports_loss_without_stopping_live_output() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let mut child = start(&directory).await;
    let path = open(&directory).await;
    let id = enable(&directory, record(0).len() as u64).await;
    let (_, mut live) = exchange(
        &directory,
        Command::Attach {
            target_id: TARGET.into(),
        },
    )
    .await;
    let mut producer = UnixStream::connect(path).await.unwrap();
    producer
        .write_all(&[record(0), record(1), record(2)].concat())
        .await
        .unwrap();
    let info = observed(&directory, 3).await;
    assert_eq!(info.dropped_records, 2);
    assert!(matches!(info.stopped, Some(broker::CollectionStop::Limit)));
    let mut data = Vec::new();
    let mut cursor = 0;
    while cursor < info.retained_bytes {
        let (chunk, next, _) = bytes(request(&directory, read(&id, cursor, 17, 0)).await);
        assert_eq!(next, cursor + chunk.len() as u64);
        data.extend(chunk);
        cursor = next;
    }
    assert_eq!(data, record(0));
    for index in 0..3 {
        let mut line = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), live.read_until(b'\n', &mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line, record(index));
    }
    error(
        request(&directory, read(&id, cursor + 1, 64, 0)).await,
        "invalid_cursor",
    );
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

#[tokio::test]
async fn waiting_reads_wake_on_data_disable_and_delete_and_old_ids_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let mut child = start(&directory).await;
    let path = open(&directory).await;
    let id = enable(&directory, 4096).await;
    let (reply, ()) = tokio::join!(request(&directory, read(&id, 0, 65536, 1000)), async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mut producer = UnixStream::connect(path).await.unwrap();
        producer.write_all(&record(0)).await.unwrap();
    });
    let (data, next, _) = bytes(reply);
    assert_eq!(data, record(0));
    let (reply, _) = tokio::join!(request(&directory, read(&id, next, 64, 1000)), async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        request(
            &directory,
            Command::ConfigureCollection {
                target_id: TARGET.into(),
                enabled: false,
                max_bytes: 4096,
            },
        )
        .await
    });
    error(reply, "collection_disabled");
    let new_id = enable(&directory, 4096).await;
    assert_ne!(id, new_id);
    error(
        request(&directory, read(&id, 0, 64, 0)).await,
        "collection_changed",
    );
    let (data, _, _) = bytes(request(&directory, read(&new_id, 0, 64, 20)).await);
    assert!(data.is_empty());
    let (reply, _) = tokio::join!(request(&directory, read(&new_id, 0, 64, 1000)), async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        request(
            &directory,
            Command::Delete {
                expected_collection: None,
                target_id: TARGET.into(),
            },
        )
        .await
    });
    error(reply, "collection_disabled");
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

#[tokio::test]
async fn restart_discards_collection_and_requires_explicit_reenable() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let mut child = start(&directory).await;
    let path = open(&directory).await;
    let id = enable(&directory, 4096).await;
    let mut producer = UnixStream::connect(path).await.unwrap();
    producer.write_all(&record(0)).await.unwrap();
    observed(&directory, 1).await;
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let mut child = start(&directory).await;
    open(&directory).await;
    error(
        request(&directory, read(&id, 0, 64, 0)).await,
        "collection_disabled",
    );
    let new_id = enable(&directory, 4096).await;
    assert_ne!(id, new_id);
    let (data, _, _) = bytes(request(&directory, read(&new_id, 0, 64, 0)).await);
    assert!(data.is_empty());
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

#[tokio::test]
async fn concurrent_producers_are_collected_without_consumers_and_reads_honor_response_bound() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let mut child = start(&directory).await;
    let path = open(&directory).await;
    let id = enable(&directory, 1024 * 1024).await;
    let mut writers = tokio::task::JoinSet::new();
    for source in 0..4 {
        let path = path.clone();
        writers.spawn(async move {
            let mut stream = UnixStream::connect(path).await.unwrap();
            for index in 0..100 {
                stream
                    .write_all(&record(source * 100 + index))
                    .await
                    .unwrap();
            }
        });
    }
    while let Some(result) = writers.join_next().await {
        result.unwrap();
    }
    let info = observed(&directory, 400).await;
    let mut collected = Vec::new();
    let mut cursor = 0;
    while cursor < info.retained_bytes {
        let (chunk, next, _) = bytes(request(&directory, read(&id, cursor, 65536, 0)).await);
        assert!(chunk.len() <= 65536);
        assert!(next > cursor);
        collected.extend(chunk);
        cursor = next;
    }
    let mut per_source = vec![Vec::new(); 4];
    for line in collected
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let record: serde_json::Value = serde_json::from_slice(line).unwrap();
        let index = record["values"][""]["index"].as_u64().unwrap() as usize;
        per_source[index / 100].push(index % 100);
    }
    for seen in per_source {
        assert_eq!(seen, (0..100).collect::<Vec<_>>());
    }
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

#[tokio::test]
async fn malformed_and_misdirected_frames_are_not_collected() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let mut child = start(&directory).await;
    let path = open(&directory).await;
    let id = enable(&directory, 4096).await;
    for invalid in [
        b"not json\n".to_vec(),
        String::from_utf8(record(0))
            .unwrap()
            .replace(TARGET, "wrong-target")
            .into_bytes(),
    ] {
        let mut producer = UnixStream::connect(&path).await.unwrap();
        producer.write_all(&invalid).await.unwrap();
        producer.shutdown().await.unwrap();
    }
    let mut producer = UnixStream::connect(&path).await.unwrap();
    producer.write_all(&record(1)).await.unwrap();
    observed(&directory, 1).await;
    let (data, _, info) = bytes(request(&directory, read(&id, 0, 65536, 0)).await);
    assert_eq!(data, record(1));
    assert_eq!(info.observed_records, 1);
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

#[tokio::test]
async fn guarded_delete_can_be_acknowledged_again_but_never_deletes_a_new_collection() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("broker");
    let mut child = start(&directory).await;
    open(&directory).await;
    let old = enable(&directory, 4096).await;
    request(
        &directory,
        Command::ConfigureCollection {
            target_id: TARGET.into(),
            enabled: false,
            max_bytes: 4096,
        },
    )
    .await;
    let current = enable(&directory, 4096).await;
    assert_ne!(old, current);
    error(
        request(
            &directory,
            Command::Delete {
                target_id: TARGET.into(),
                expected_collection: Some(old),
            },
        )
        .await,
        "collection_changed",
    );
    assert!(
        matches!(request(&directory,Command::Inspect{target_id:TARGET.into()}).await,Reply::Endpoint{endpoint} if endpoint.collection.as_ref().unwrap().collection_id==current)
    );
    for _ in 0..2 {
        assert!(
            matches!(request(&directory,Command::Delete{target_id:TARGET.into(),expected_collection:Some(current)}).await,Reply::Deleted{target_id} if target_id==TARGET)
        );
    }
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
