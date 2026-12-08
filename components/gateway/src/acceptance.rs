//! Isolated transport acceptance: private Unix listeners, no runtime/provider.
use super::*;
use crate::native_fixture::Listener as UnixListener;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_rustls::{TlsConnector, client::TlsStream};

type Client = BufReader<TlsStream<DuplexStream>>;
type Server = tokio::task::JoinHandle<Result<(), Rejection>>;
pub fn tls_identity() -> (TlsAcceptor, TlsConnector) {
    (auth::tls_acceptor().unwrap(), auth_tests::connector())
}
async fn connect(gateway: Gateway) -> (Client, Server) { connect_shared(Arc::new(gateway)).await }
async fn connect_shared(gateway:Arc<Gateway>)->(Client,Server){
    let (client, server) = tokio::io::duplex(16384);
    let task = tokio::spawn(serve(
        server,
        auth::tls_acceptor().unwrap(),
        gateway,
        auth_tests::credentials(),
        CancellationToken::new(),
        Admission::new().pending().unwrap(),
    ));
    let stream = auth_tests::connector()
        .connect("127.0.0.1".try_into().unwrap(), client)
        .await
        .unwrap();
    let mut client = BufReader::new(stream);
    auth_tests::login(&mut client, auth_tests::PHRASE)
        .await
        .unwrap();
    (client, task)
}
fn route(path: &std::path::Path) -> Gateway {
    let mut gateway = Gateway::fixture();
    gateway.config.routes.insert("native".into(), path.into());
    gateway
}

async fn send(client: &mut Client, value: serde_json::Value) {
    client::write(client.get_mut(), &value).await.unwrap();
}
async fn read(client: &mut Client) -> serde_json::Value {
    serde_json::from_slice(
        &tokio::time::timeout(
            Duration::from_secs(3),
            client::line(client, bridge::FRAME_LIMIT),
        )
        .await
        .unwrap()
        .unwrap(),
    )
    .unwrap()
}
fn request(op: &str) -> serde_json::Value {
    json!({"id":client::trace(),"epoch":"test-epoch","op":op})
}
async fn ping(client: &mut Client) {
    let r = request("ping");
    send(client, r.clone()).await;
    assert_eq!(read(client).await, json!({"type":"pong","id":r["id"]}));
}

#[tokio::test]
async fn one_tls_login_many_native_calls_and_native_eof_does_not_disconnect() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("socket");
    let mut listener = UnixListener::bind(&path).unwrap();
    let backend = tokio::spawn(async move {
        for n in 0..12 {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let native: serde_json::Value =
                serde_json::from_slice(&client::line(&mut reader, 4096).await.unwrap()).unwrap();
            assert_eq!(native, json!({"prompt":n}));
            client::write(reader.get_mut(), &json!({"accepted":n}))
                .await
                .unwrap();
        }
    });
    let (mut client, server) = connect(route(&path)).await;
    for n in 0..12 {
        let mut r = request("call");
        r["route"] = json!("native");
        r["frame"] = json!({"prompt":n});
        send(&mut client, r.clone()).await;
        assert_eq!(
            read(&mut client).await,
            json!({"type":"reply","id":r["id"],"frame":{"accepted":n}})
        );
    }
    ping(&mut client).await;
    client.get_mut().shutdown().await.unwrap();
    server.await.unwrap().unwrap();
    backend.await.unwrap();
}

#[tokio::test]
async fn silent_stream_bursts_and_partial_command_share_one_connection() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("socket");
    let mut listener = UnixListener::bind(&path).unwrap();
    let (mut client, server) = connect(route(&path)).await;
    let mut r = request("stream");
    r["route"] = json!("native");
    r["frame"] = json!({"attach":"output"});
    send(&mut client, r.clone()).await;
    let (stream, _) = listener.accept().await.unwrap();
    let mut backend = BufReader::new(stream);
    client::line(&mut backend, 4096).await.unwrap();
    // Silent native output cannot block even a partially transmitted command.
    let p = request("ping");
    let bytes = serde_json::to_vec(&p).unwrap();
    let split = bytes.len() / 2;
    client.get_mut().write_all(&bytes[..split]).await.unwrap();
    for n in 0..64 {
        client::write(backend.get_mut(), &json!({"delta":n}))
            .await
            .unwrap();
        let event = read(&mut client).await;
        assert_eq!(event["id"], r["id"]);
        assert_eq!(event["frame"]["delta"], n);
    }
    client.get_mut().write_all(&bytes[split..]).await.unwrap();
    client.get_mut().write_all(b"\n").await.unwrap();
    assert_eq!(read(&mut client).await["type"], "pong");
    let mut stop = request("stop");
    stop["stream_id"] = r["id"].clone();
    send(&mut client, stop).await;
    assert_eq!(read(&mut client).await["type"], "stopped");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), backend.get_mut().read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    ping(&mut client).await;
    client.get_mut().shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn route_rejection_and_lost_native_reply_never_replay_or_end_session() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("socket");
    let mut listener = UnixListener::bind(&path).unwrap();
    let (mut client, server) = connect(route(&path)).await;
    let mut r = request("call");
    r["route"] = json!("unknown");
    r["frame"] = json!({});
    send(&mut client, r.clone()).await;
    assert_eq!(
        read(&mut client).await,
        json!({"type":"error","id":r["id"],"code":"route_not_configured","forwarded":false})
    );
    r["id"] = json!(client::trace());
    r["route"] = json!("native");
    send(&mut client, r.clone()).await;
    let (stream, _) = listener.accept().await.unwrap();
    let mut backend = BufReader::new(stream);
    client::line(&mut backend, 4096).await.unwrap();
    drop(backend);
    let error = read(&mut client).await;
    assert_eq!(error["code"], "native_connection_closed");
    assert_eq!(error["forwarded"], true);
    assert!(
        tokio::time::timeout(Duration::from_millis(25), listener.accept())
            .await
            .is_err()
    );
    ping(&mut client).await;
    client.get_mut().shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn minutes_of_silent_output_are_not_a_timeout_while_heartbeats_continue() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("socket");
    let mut listener = UnixListener::bind(&path).unwrap();
    let (mut client, server) = connect(route(&path)).await;
    let mut r = request("stream");
    r["route"] = json!("native");
    r["frame"] = json!({});
    send(&mut client, r.clone()).await;
    let (stream, _) = listener.accept().await.unwrap();
    let mut backend = BufReader::new(stream);
    client::line(&mut backend, 4096).await.unwrap();
    for _ in 0..20 {
        tokio::time::advance(Duration::from_secs(30)).await;
        ping(&mut client).await;
    }
    client::write(
        backend.get_mut(),
        &json!({"delta":"after ten quiet minutes"}),
    )
    .await
    .unwrap();
    assert_eq!(
        read(&mut client).await["frame"]["delta"],
        "after ten quiet minutes"
    );
    client.get_mut().shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[test]
fn config_has_routes_not_domain_configuration() {
    let value = json!({"bind":"127.0.0.1:0","key_phrase_file":"/private/phrase",
        "routes":{"host":"/run/private/host.sock","invoke":"/run/private/gate.sock"}});
    let config: Config = serde_json::from_value(value.clone()).unwrap();
    config.validate().unwrap();
    for (key, replacement) in [
        ("routes", json!({})),
        ("routes", json!({"bad/route":"/x"})),
        ("routes", json!({"host":"relative"})),
        ("bind", json!("hostname:123")),
    ] {
        let mut invalid = value.clone();
        invalid[key] = replacement;
        let config: Config = serde_json::from_value(invalid).unwrap();
        assert!(config.validate().is_err());
    }
    let mut old = value;
    old["goal_database"] = json!("/private/db");
    assert!(serde_json::from_value::<Config>(old).is_err());
}

#[tokio::test]
async fn reconnect_recovers_the_same_native_call_after_phone_loses_acknowledgement(){
    let directory=tempfile::tempdir().unwrap();let path=directory.path().join("native.sock");let mut listener=UnixListener::bind(&path).unwrap();
    let mut gateway=Gateway::fixture();gateway.config.routes.insert("invoke".into(),path);let gateway=Arc::new(gateway);
    let frame=json!({"id":"one-logical-prompt","request":{"operation":"runtime_submit_goal","input":{"prompt":"hello"}}});
    let (mut first,server)=connect_shared(gateway.clone()).await;
    send(&mut first,json!({"op":"call","id":uuid::Uuid::new_v4().to_string(),"epoch":"test-epoch","route":"invoke","frame":frame})).await;
    let (socket,_)=listener.accept().await.unwrap();let mut native=BufReader::new(socket);let mut received=String::new();tokio::io::AsyncBufReadExt::read_line(&mut native,&mut received).await.unwrap();
    drop(first);let _transport_result=tokio::time::timeout(Duration::from_secs(3),server).await.unwrap().unwrap();
    native.get_mut().write_all(b"{\"failure\":null,\"process\":{\"exit_code\":0},\"accepted\":true}\n").await.unwrap();
    let (mut second,server)=connect_shared(gateway).await;
    send(&mut second,json!({"op":"call","id":uuid::Uuid::new_v4().to_string(),"epoch":"test-epoch","route":"invoke","frame":frame})).await;
    assert_eq!(tokio::time::timeout(Duration::from_secs(3),read(&mut second)).await.unwrap()["frame"]["accepted"],true);
    assert!(tokio::time::timeout(Duration::from_millis(100),listener.accept()).await.is_err());drop(second);let _transport_result=server.await.unwrap();
}
