//! Focused TLS/protocol rejection tests. No runtime services or provider calls.
use super::*;
use bridge::Gateway;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_rustls::{TlsConnector, client::TlsStream};

use crate::auth_tests::{credentials, PHRASE};
use crate::network::HELLO_LIMIT;
type Client = BufReader<TlsStream<DuplexStream>>;
type Server = tokio::task::JoinHandle<Result<(), Rejection>>;

pub(super) async fn connect(acceptor: &TlsAcceptor, connector: &TlsConnector, admission: &Admission) -> (Client, Server) {
    let (client, server) = tokio::io::duplex(16 * 1024);
    let server = tokio::spawn(serve(server, acceptor.clone(), Arc::new(Gateway::fixture()),
        credentials(), CancellationToken::new(), admission.pending().unwrap()));
    let stream = connector.connect("localhost".try_into().unwrap(), client).await.unwrap();
    (BufReader::new(stream), server)
}
async fn authenticate(client: &mut Client) {
    auth_tests::login(client, PHRASE).await.unwrap();
}
async fn ping(client: &mut Client) {
    let id = client::trace();
    client::write(client.get_mut(), &json!({"id":id,"epoch":"test-epoch","op":"ping"})).await.unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&client::line(client, 4096).await.unwrap()).unwrap();
    assert_eq!(reply["id"], json!(id));
    assert_eq!(reply["type"], "pong");
}
async fn rejection(server: Server) -> Rejection {
    let error = tokio::time::timeout(Duration::from_secs(3), server).await.unwrap().unwrap().unwrap_err();
    assert!(!format!("{error:?}").contains(PHRASE));
    error
}

#[tokio::test]
async fn wrong_hello_and_malformed_requests_are_reported_without_affecting_another_client() {
    let (acceptor, connector) = acceptance::tls_identity();
    let admission = Admission::new();
    let (mut healthy, healthy_server) = connect(&acceptor, &connector, &admission).await;
    authenticate(&mut healthy).await;
    for (hello, code) in [
        (json!({"protocol":"wrong","version":2,"suite":auth::SUITE,"ke1":""}), "wrong_protocol"),
        (json!({"protocol":"mrc-gateway","version":1,"suite":auth::SUITE,"ke1":""}), "unsupported_version"),
        (json!({"protocol":"mrc-gateway","version":2,"suite":"wrong","ke1":""}), "unsupported_suite"),
        (json!({"protocol":"mrc-gateway","version":2,"suite":auth::SUITE,"ke1":"%%%"}), "invalid_pake_message"),
        (json!({"protocol":"mrc-gateway","version":2,"suite":auth::SUITE,"ke1":"AA=="}), "invalid_pake_message"),
        (json!({"protocol":"mrc-gateway","version":1,"token":PHRASE}), "invalid_shape"),
        (json!({"protocol":"mrc-gateway","version":2,"suite":auth::SUITE,"ke1":"","extra":PHRASE}), "invalid_shape"),
    ] {
        let (mut client, server) = connect(&acceptor, &connector, &admission).await;
        client::write(client.get_mut(), &hello).await.unwrap();
        let error = rejection(server).await;
        assert_eq!(error.stage, "hello");
        assert_eq!(error.code, code);
        ping(&mut healthy).await;
    }
    let id = client::trace();
    for (bytes, code) in [
        (b"\xff\n".to_vec(), "invalid_json"),
        (b"{\n".to_vec(), "invalid_json"),
        (format!("{{\"id\":\"{id}\",\"epoch\":\"test-epoch\",\"op\":\"ping\",\"op\":\"ping\"}}\n").into_bytes(), "invalid_json"),
        (format!("{{\"id\":\"{id}\",\"epoch\":\"test-epoch\",\"op\":\"unknown\"}}\n").into_bytes(), "invalid_shape"),
        (b"{\"id\":\"bad\",\"epoch\":\"test-epoch\",\"op\":\"ping\"}\n".to_vec(), "invalid_shape"),
        (format!("{}0{}\n", "[".repeat(256), "]".repeat(256)).into_bytes(), "invalid_json"),
    ] {
        let (mut client, server) = connect(&acceptor, &connector, &admission).await;
        authenticate(&mut client).await;
        client.get_mut().write_all(&bytes).await.unwrap();
        let error = rejection(server).await;
        assert_eq!(error.stage, "session");
        assert_eq!(error.code, code);
        ping(&mut healthy).await;
    }
    healthy.get_mut().shutdown().await.unwrap();
    assert!(healthy_server.await.unwrap().is_ok());
}

#[tokio::test]
async fn clean_close_truncated_frame_and_oversized_hello_remain_distinct() {
    let (acceptor, connector) = acceptance::tls_identity();
    let admission = Admission::new();
    for authenticated in [false, true] {
        let (mut client, server) = connect(&acceptor, &connector, &admission).await;
        if authenticated { authenticate(&mut client).await; }
        client.get_mut().shutdown().await.unwrap();
        assert_eq!(client.get_mut().read(&mut [0; 1]).await.unwrap(), 0);
        assert!(server.await.unwrap().is_ok());
        let (mut client, server) = connect(&acceptor, &connector, &admission).await;
        if authenticated { authenticate(&mut client).await; }
        client.get_mut().write_all(b"{").await.unwrap();
        client.get_mut().shutdown().await.unwrap();
        assert_eq!(rejection(server).await.code, "truncated_frame");
    }
    let (mut client, server) = connect(&acceptor, &connector, &admission).await;
    client.get_mut().write_all(&vec![b'x'; HELLO_LIMIT + 1]).await.unwrap();
    let error = rejection(server).await;
    assert_eq!(error.code, "frame_limit");
    assert_eq!(error.facts["limit_bytes"], HELLO_LIMIT);
}

#[tokio::test]
async fn invalid_tls_record_is_rejected_before_and_after_authentication() {
    let (acceptor, connector) = acceptance::tls_identity();
    let admission = Admission::new();
    for authenticated in [false, true] {
        let (mut client, server) = connect(&acceptor, &connector, &admission).await;
        if authenticated { authenticate(&mut client).await; }
        // Bypass the test client's TLS writer to damage an application record.
        let mut record = vec![23, 3, 3, 0, 17];
        record.extend_from_slice(&[0; 17]);
        client.get_mut().get_mut().0.write_all(&record).await.unwrap();
        let error = rejection(server).await;
        assert_eq!(error.code, "tls_failed");
        assert_eq!(error.facts["tls_category"], "decrypt_error");
        if authenticated { assert_eq!(error.stage, "session"); }
        else { assert!(matches!(error.stage, "tls" | "hello")); }
    }
}

#[tokio::test(start_paused = true)]
async fn establishment_deadlines_and_shutdown_release_pending_capacity() {
    let (acceptor, connector) = acceptance::tls_identity();
    let admission = Admission::new();
    // Eight silent TLS peers occupy only pending admission and expire naturally.
    let mut clients = Vec::new();
    let mut servers = Vec::new();
    for _ in 0..8 {
        let (client, server) = tokio::io::duplex(8192);
        clients.push(client);
        servers.push(tokio::spawn(serve(server, acceptor.clone(), Arc::new(Gateway::fixture()),
            credentials(), CancellationToken::new(), admission.pending().unwrap())));
    }
    assert_eq!(admission.pending().err().unwrap().code, "pending_capacity");
    for server in servers { assert_eq!(server.await.unwrap().unwrap_err().code, "tls_timeout"); }
    drop(clients);
    let (mut client, server) = connect(&acceptor, &connector, &admission).await;
    assert_eq!(server.await.unwrap().unwrap_err().code, "auth_timeout");
    // Valid established input keeps its existing idle contract, not a work deadline.
    let (mut client2, server) = connect(&acceptor, &connector, &admission).await;
    authenticate(&mut client2).await;
    assert_eq!(server.await.unwrap().unwrap_err().code, "heartbeat_timeout");
    // Shutdown during TLS does not wait for the establishment deadline.
    let (_client, server) = tokio::io::duplex(8192);
    let stop = CancellationToken::new(); stop.cancel();
    let start = tokio::time::Instant::now();
    assert!(serve(server, acceptor.clone(), Arc::new(Gateway::fixture()), credentials(), stop, admission.pending().unwrap()).await.is_ok());
    assert_eq!(start.elapsed(), Duration::ZERO);
    // All permits were returned, and a new connection can authenticate.
    let (mut final_client, server) = connect(&acceptor, &connector, &admission).await;
    authenticate(&mut final_client).await;
    final_client.get_mut().shutdown().await.unwrap();
    assert!(server.await.unwrap().is_ok());
    // Keep the unauthed client alive throughout its timeout above.
    let _ = &mut client;
}
