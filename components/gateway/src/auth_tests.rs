//! Executable client reference for protocol v2, plus authentication regressions.
//! Only IP/port (the transport) and phrase are supplied. No certificate profile.
use super::*;
use bridge::Gateway;
use auth::{Suite, Credentials};
use opaque_ke::{ClientLogin, ClientLoginFinishParameters, CredentialResponse};
use rand::rngs::OsRng;
use std::{path::Path, sync::OnceLock};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_rustls::{TlsConnector, client::TlsStream, rustls};

pub const PHRASE: &str = "test phrase must never appear in diagnostics";
pub fn credentials() -> Arc<Credentials> {
    static VALUE: OnceLock<Arc<Credentials>> = OnceLock::new();
    VALUE.get_or_init(|| Arc::new(Credentials::from_phrase(PHRASE.as_bytes()).unwrap())).clone()
}

/// The TLS certificate is provisional, NOT an authenticated server identity.
/// Its CertificateVerify signature is checked; channel-bound OPAQUE must then
/// succeed before trusting the peer or sending ANY application request.
#[derive(Debug)]
struct PhraseAuthenticatedPeer;
impl rustls::client::danger::ServerCertVerifier for PhraseAuthenticatedPeer {
    fn verify_server_cert(&self, _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>], _: &rustls::pki_types::ServerName<'_>,
        _: &[u8], _: rustls::pki_types::UnixTime)
        -> Result<rustls::client::danger::ServerCertVerified, rustls::Error>
    { Ok(rustls::client::danger::ServerCertVerified::assertion()) }
    fn verify_tls12_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct)
        -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error>
    { Err(rustls::Error::General("TLS 1.2 is not supported".into())) }
    fn verify_tls13_signature(&self, message: &[u8], cert: &rustls::pki_types::CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct)
        -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error>
    { rustls::crypto::verify_tls13_signature(message, cert, signature,
        &rustls::crypto::ring::default_provider().signature_verification_algorithms) }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider().signature_verification_algorithms.supported_schemes()
    }
}
pub fn connector() -> TlsConnector {
    let mut config = rustls::ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .dangerous().with_custom_certificate_verifier(Arc::new(PhraseAuthenticatedPeer))
        .with_no_client_auth();
    config.enable_early_data = false;
    config.resumption = rustls::client::Resumption::disabled();
    TlsConnector::from(Arc::new(config))
}
pub fn hello(ke1: &[u8]) -> serde_json::Value {
    json!({"protocol":"mrc-gateway","version":auth::VERSION,"suite":auth::SUITE,"ke1":auth::encode(ke1)})
}
pub fn binding<S: AsyncRead + AsyncWrite + Unpin>(client: &BufReader<TlsStream<S>>) -> [u8; 32] {
    client.get_ref().get_ref().1.export_keying_material([0; 32], auth::EXPORTER_LABEL, Some(&[])).unwrap()
}
pub async fn login<S: AsyncRead + AsyncWrite + Unpin>(client: &mut BufReader<TlsStream<S>>, phrase: &str)
    -> Result<serde_json::Value, Rejection>
{
    let start = ClientLogin::<Suite>::start(&mut OsRng, phrase.as_bytes()).unwrap();
    client::write(client.get_mut(), &hello(&start.message.serialize())).await.unwrap();
    let bytes = network::frame(client, network::HELLO_LIMIT, "hello").await?.unwrap();
    let response: auth::Challenge = network::decode(&bytes, network::HELLO_LIMIT, "hello")?;
    assert_eq!(response.protocol, "mrc-gateway");
    assert_eq!(response.version, auth::VERSION);
    assert_eq!(response.suite, auth::SUITE);
    let context = auth::context(&binding(client));
    let finish = start.state.finish(&mut OsRng, phrase.as_bytes(),
        CredentialResponse::<Suite>::deserialize(&auth::decode(&response.ke2, auth::KE2_BYTES)?).unwrap(),
        ClientLoginFinishParameters::new(Some(&context), auth::identifiers(), Some(&auth::stretching())))
        .map_err(|_| Rejection::new("hello", "authentication_failed"))?;
    let finish = json!({"ke3":auth::encode(&finish.message.serialize())});
    client::write(client.get_mut(), &finish).await.unwrap();
    let welcome: serde_json::Value = serde_json::from_slice(&client::line(client,4096).await.unwrap()).unwrap();
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["version"], 2);
    assert_eq!(welcome["transport"], bridge::TRANSPORT);
    assert_eq!(welcome["transport_version"], bridge::TRANSPORT_VERSION);
    Ok(finish)
}

#[tokio::test]
async fn wrong_phrase_never_authenticates_and_certificates_need_no_provisioning() {
    for correct in [false, true, true] {
        // Each iteration uses a new unrelated certificate and registration setup.
        let (c,s) = tokio::io::duplex(16384);
        let acceptor = auth::tls_acceptor().unwrap();
        let credentials = Arc::new(Credentials::from_phrase(PHRASE.as_bytes()).unwrap());
        let stop = CancellationToken::new();
        let server = tokio::spawn(serve(s, acceptor, Arc::new(Gateway::fixture()), credentials,
            stop.clone(), Admission::new().pending().unwrap()));
        // Numeric destination; no DNS/certificate name or root store supplied.
        let stream = connector().connect("127.0.0.1".try_into().unwrap(), c).await.unwrap();
        let mut client = BufReader::new(stream);
        let result = login(&mut client, if correct { PHRASE } else { "a different incorrect phrase" }).await;
        if correct {
            assert!(result.is_ok());
            stop.cancel();
            assert!(server.await.unwrap().is_ok());
        } else {
            assert_eq!(result.unwrap_err().code, "authentication_failed");
            client.get_mut().shutdown().await.unwrap();
            assert_eq!(server.await.unwrap().unwrap_err().code, "authentication_incomplete");
        }
    }
}

#[tokio::test]
async fn recorded_finalization_is_rejected_on_a_new_connection() {
    let acceptor = auth::tls_acceptor().unwrap();
    let admission = Admission::new();
    let (mut first, server) = super::network_tests::connect(&acceptor, &connector(), &admission).await;
    let proof = login(&mut first, PHRASE).await.unwrap();
    first.get_mut().shutdown().await.unwrap(); assert!(server.await.unwrap().is_ok());
    let (mut second, server) = super::network_tests::connect(&acceptor, &connector(), &admission).await;
    let start = ClientLogin::<Suite>::start(&mut OsRng, PHRASE.as_bytes()).unwrap();
    client::write(second.get_mut(), &hello(&start.message.serialize())).await.unwrap();
    let _: auth::Challenge = network::decode(&client::line(&mut second,4096).await.unwrap(),4096,"hello").unwrap();
    client::write(second.get_mut(), &proof).await.unwrap();
    assert_eq!(server.await.unwrap().unwrap_err().code, "authentication_failed");
}

#[tokio::test]
async fn tls_terminating_relay_cannot_forward_authentication() {
    let (client_io, attacker_io) = tokio::io::duplex(16384);
    let (attacker_backend_io, backend_io) = tokio::io::duplex(16384);
    let stop = CancellationToken::new();
    let backend = tokio::spawn(serve(backend_io, auth::tls_acceptor().unwrap(), Arc::new(Gateway::fixture()),
        credentials(), stop.clone(), Admission::new().pending().unwrap()));
    let attacker = tokio::spawn(async move {
        let mut victim = BufReader::new(auth::tls_acceptor().unwrap().accept(attacker_io).await.unwrap());
        let mut real = BufReader::new(connector().connect("127.0.0.1".try_into().unwrap(), attacker_backend_io).await.unwrap());
        let ke1 = client::line(&mut victim,4096).await.unwrap(); real.get_mut().write_all(&ke1).await.unwrap();
        let ke2 = client::line(&mut real,4096).await.unwrap(); victim.get_mut().write_all(&ke2).await.unwrap();
        // The victim must not send KE3 or any application request to the relay.
        assert!(network::frame(&mut victim,4096,"hello").await.unwrap().is_none());
        real.get_mut().shutdown().await.unwrap();
    });
    let mut victim = BufReader::new(connector().connect("127.0.0.1".try_into().unwrap(), client_io).await.unwrap());
    assert_eq!(login(&mut victim,PHRASE).await.unwrap_err().code,"authentication_failed");
    victim.get_mut().shutdown().await.unwrap();
    attacker.await.unwrap();
    assert_eq!(backend.await.unwrap().unwrap_err().code,"authentication_incomplete");
}

#[test]
fn phrase_file_validation_is_private_bounded_and_exact() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap(); let path = dir.path().join("phrase");
    std::fs::write(&path, format!("{PHRASE}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(Credentials::load(&path),Err(e) if e.code=="key_phrase_requires_private_regular_file"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(Credentials::load(&path).is_ok());
    for invalid in [b"short".to_vec(), vec![b'x';1025], vec![0xff;16], b"sixteen bytes but\nembedded newline".to_vec()] {
        std::fs::write(&path, invalid).unwrap(); assert!(Credentials::load(&path).is_err());
    }
    let link = dir.path().join("link"); symlink(&path,&link).unwrap(); assert!(Credentials::load(&link).is_err());
    assert!(Credentials::load(Path::new("relative")).is_err());
}

#[tokio::test(start_paused = true)]
async fn authentication_deadline_covers_waiting_for_finalization() {
    let (mut client, server) = super::network_tests::connect(&auth::tls_acceptor().unwrap(),
        &connector(), &Admission::new()).await;
    let start = ClientLogin::<Suite>::start(&mut OsRng, PHRASE.as_bytes()).unwrap();
    client::write(client.get_mut(), &hello(&start.message.serialize())).await.unwrap();
    let _: auth::Challenge = network::decode(&client::line(&mut client,4096).await.unwrap(),4096,"hello").unwrap();
    tokio::time::advance(Duration::from_secs(11)).await;
    assert_eq!(server.await.unwrap().unwrap_err().code,"auth_timeout");
}

#[test]
fn opaque_interoperability_vector() {
    use opaque_ke::{ClientRegistration, ClientRegistrationFinishParameters, ServerLogin,
        ServerLoginParameters, ServerRegistration, ServerSetup};
    use rand::SeedableRng;
    use rand_chacha::ChaCha20Rng;
    use sha2::{Digest, Sha256};
    let phrase = "MRC test phrase — never use in deployment";
    let setup = ServerSetup::<Suite>::new(&mut ChaCha20Rng::from_seed([1;32]));
    let registration = ClientRegistration::<Suite>::start(&mut ChaCha20Rng::from_seed([2;32]),phrase.as_bytes()).unwrap();
    let response = ServerRegistration::<Suite>::start(&setup,registration.message,auth::CLIENT_ID).unwrap();
    let upload = registration.state.finish(&mut ChaCha20Rng::from_seed([3;32]),phrase.as_bytes(),response.message,
        ClientRegistrationFinishParameters { identifiers:auth::identifiers(),ksf:Some(&auth::stretching()) }).unwrap();
    let record = ServerRegistration::<Suite>::finish(upload.message);
    let login = ClientLogin::<Suite>::start(&mut ChaCha20Rng::from_seed([4;32]),phrase.as_bytes()).unwrap();
    let context = auth::context(&[0x42;32]);
    let params = ServerLoginParameters { context:Some(&context), identifiers:auth::identifiers() };
    let server = ServerLogin::<Suite>::start(&mut ChaCha20Rng::from_seed([5;32]),&setup,Some(record),login.message.clone(),auth::CLIENT_ID,params.clone()).unwrap();
    let client = login.state.finish(&mut ChaCha20Rng::from_seed([6;32]),phrase.as_bytes(),server.message.clone(),
        ClientLoginFinishParameters::new(Some(&context),auth::identifiers(),Some(&auth::stretching()))).unwrap();
    let server_finish = server.state.finish(client.message.clone(),params).unwrap();
    assert_eq!(client.session_key,server_finish.session_key);
    assert_eq!(login.message.serialize().len(),auth::KE1_BYTES);
    assert_eq!(server.message.serialize().len(),auth::KE2_BYTES);
    assert_eq!(client.message.serialize().len(),auth::KE3_BYTES);
    let vector = json!({
        "warning":"TEST ONLY. Never use these phrase, randomness or keys in a deployment.",
        "protocol":"mrc-gateway", "version":2, "suite":auth::SUITE, "phrase":phrase,
        "rng":"rand_chacha 0.3 ChaCha20Rng::from_seed([seed_byte;32]); seeds setup=1, registration_start=2, registration_finish=3, client_login=4, server_login=5, client_finish=6",
        "tls_exporter_base64":auth::encode(&[0x42;32]),
        "context_base64":auth::encode(&context),
        "ke1":auth::encode(&login.message.serialize()),
        "ke2":auth::encode(&server.message.serialize()),
        "ke3":auth::encode(&client.message.serialize()),
        "session_key_sha256_base64":auth::encode(&Sha256::digest(&client.session_key)),
    });
    let expected: serde_json::Value = serde_json::from_str(include_str!("../../../tests/components/gateway/fixtures/auth-v2.json")).unwrap();
    assert_eq!(vector, expected);
}

#[test]
fn pake_wire_encoding_is_canonical_and_rejects_trailing_data() {
    for length in [auth::KE1_BYTES,auth::KE2_BYTES,auth::KE3_BYTES] {
        let bytes = vec![0x42;length]; let encoded = auth::encode(&bytes);
        assert_eq!(auth::decode(&encoded,length).unwrap(),bytes);
        assert!(auth::decode(&auth::encode(&vec![0x42;length+1]),length).is_err());
        assert!(auth::decode(&auth::encode(&vec![0x42;length-1]),length).is_err());
        assert!(auth::decode(&(encoded.clone()+"\n"),length).is_err());
        assert!(auth::decode(&(encoded+"AAAA"),length).is_err());
    }
    let good = auth::encode(&vec![0x42;auth::KE3_BYTES]);
    assert!(auth::decode(good.trim_end_matches('='),auth::KE3_BYTES).is_err());
}

#[tokio::test]
async fn real_tcp_phrase_authentication_and_ping() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream,_) = listener.accept().await.unwrap();
        serve(stream,auth::tls_acceptor().unwrap(),Arc::new(Gateway::fixture()),credentials(),
            CancellationToken::new(),Admission::new().pending().unwrap()).await
    });
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut client = BufReader::new(connector().connect("127.0.0.1".try_into().unwrap(),stream).await.unwrap());
    login(&mut client,PHRASE).await.unwrap();
    client::write(client.get_mut(),&json!({"id":client::trace(),"epoch":"test-epoch","op":"ping"})).await.unwrap();
    let reply:serde_json::Value=serde_json::from_slice(&client::line(&mut client,4096).await.unwrap()).unwrap();
    assert_eq!(reply["type"],"pong");
    client.get_mut().shutdown().await.unwrap();
    assert!(server.await.unwrap().is_ok());
}
