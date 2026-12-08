//! Phrase authentication, not a password sent through unverified TLS.
//! OPAQUE (RFC 9807) authenticates both parties; its context binds the exchange
//! to this TLS 1.3 session (RFC 9266), preventing credential-forwarding MITM.
use crate::{client, failure::Failure, network::{self, Rejection, HELLO_LIMIT}};
use base64::{Engine, engine::general_purpose::STANDARD};
use opaque_ke::{
    CipherSuite, ClientRegistration, ClientRegistrationFinishParameters,
    CredentialFinalization, CredentialRequest, Identifiers, ServerLogin,
    ServerLoginParameters, ServerRegistration, ServerSetup,
    argon2::{Algorithm, Argon2, Params, Version},
};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::{io::Read, os::unix::fs::{OpenOptionsExt, PermissionsExt}, path::Path, sync::Arc};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio_rustls::{TlsAcceptor, rustls};
use zeroize::{Zeroize, Zeroizing};

pub const VERSION: u8 = 2;
pub const SUITE: &str = "opaque-ristretto255-sha512-argon2id-v1";
pub const KE1_BYTES: usize = 96;
pub const KE2_BYTES: usize = 320;
pub const KE3_BYTES: usize = 64;
pub const CLIENT_ID: &[u8] = b"mrc-gateway/2/client";
pub const SERVER_ID: &[u8] = b"mrc-gateway/2/server";
pub const EXPORTER_LABEL: &[u8] = b"EXPORTER-Channel-Binding";
pub const CONTEXT_PREFIX: &[u8] = b"mrc-gateway/2/opaque-ristretto255-sha512-argon2id-v1\0";

pub struct Suite;
impl CipherSuite for Suite {
    type OprfCs = opaque_ke::Ristretto255;
    type KeyExchange = opaque_ke::TripleDh<opaque_ke::Ristretto255, sha2::Sha512>;
    type Ksf = Argon2<'static>;
}

pub fn identifiers() -> Identifiers<'static> {
    Identifiers { client: Some(CLIENT_ID), server: Some(SERVER_ID) }
}
pub fn stretching() -> Argon2<'static> {
    Argon2::new(Algorithm::Argon2id, Version::V0x13,
        Params::new(19456, 2, 1, Some(64)).expect("fixed Argon2 parameters"))
}
pub fn context(binding: &[u8; 32]) -> Vec<u8> {
    [CONTEXT_PREFIX, binding.as_slice()].concat()
}

// No Debug implementation: these are authentication secrets.
pub struct Credentials {
    setup: ServerSetup<Suite>,
    record: ServerRegistration<Suite>,
}
impl Credentials {
    pub fn from_phrase(phrase: &[u8]) -> Result<Self, Failure> {
        let mut rng = OsRng;
        let setup = ServerSetup::<Suite>::new(&mut rng);
        let start = ClientRegistration::<Suite>::start(&mut rng, phrase)
            .map_err(|_| client::failure("phrase_registration_failed"))?;
        let response = ServerRegistration::<Suite>::start(&setup, start.message, CLIENT_ID)
            .map_err(|_| client::failure("phrase_registration_failed"))?;
        let mut upload = start.state.finish(&mut rng, phrase, response.message,
            ClientRegistrationFinishParameters { identifiers: identifiers(), ksf: Some(&stretching()) })
            .map_err(|_| client::failure("phrase_registration_failed"))?;
        upload.export_key.zeroize();
        Ok(Self { setup, record: ServerRegistration::finish(upload.message) })
    }
    pub fn load(path: &Path) -> Result<Self, Failure> {
        if !path.is_absolute() { return Err(client::failure("configuration_requires_absolute_paths")); }
        let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path).map_err(|_| client::failure("key_phrase_read_failed"))?;
        let metadata = file.metadata().map_err(|_| client::failure("key_phrase_read_failed"))?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(client::failure("key_phrase_requires_private_regular_file"));
        }
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(1027).read_to_end(&mut bytes).map_err(|_| client::failure("key_phrase_read_failed"))?;
        // One file line terminator is allowed. No trimming or Unicode normalization.
        if bytes.ends_with(b"\n") { bytes.pop(); if bytes.ends_with(b"\r") { bytes.pop(); } }
        let phrase = std::str::from_utf8(&bytes).map_err(|_| client::failure("invalid_key_phrase"))?;
        if !(16..=1024).contains(&bytes.len()) || phrase.chars().any(char::is_control) {
            return Err(client::failure("key_phrase_requires_16_to_1024_utf8_bytes_without_controls"));
        }
        Self::from_phrase(&bytes)
    }
}

/// A fresh in-memory TLS identity each process start; no certificate provisioning.
/// Peer identity is established by channel-bound OPAQUE, not by this certificate.
pub fn tls_acceptor() -> Result<TlsAcceptor, Failure> {
    let identity = rcgen::generate_simple_self_signed(vec!["mrc-gateway.invalid".into()])
        .map_err(|_| client::failure("tls_identity_generation_failed"))?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der());
    let mut config = rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_no_client_auth().with_single_cert(vec![identity.cert.der().clone()], key.into())
        .map_err(|_| client::failure("invalid_tls_identity"))?;
    config.max_early_data_size = 0;
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    Ok(TlsAcceptor::from(Arc::new(config)))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hello { pub protocol: String, pub version: u8, pub suite: String, pub ke1: String }
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Challenge { pub protocol: String, pub version: u8, pub suite: String, pub ke2: String }
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finish { pub ke3: String }

pub fn encode(bytes: &[u8]) -> String { STANDARD.encode(bytes) }
pub fn decode(bytes: &str, expected: usize) -> Result<Vec<u8>, Rejection> {
    // opaque-ke deserializers consume a prefix. Our wire protocol requires an
    // exact message, not a valid prefix followed by attacker-controlled bytes.
    if bytes.len() != expected.div_ceil(3) * 4 {
        return Err(Rejection::new("hello", "invalid_pake_message"));
    }
    let decoded = STANDARD.decode(bytes).map_err(|_| Rejection::new("hello", "invalid_pake_message"))?;
    if decoded.len() != expected { return Err(Rejection::new("hello", "invalid_pake_message")); }
    Ok(decoded)
}

/// Called under one authentication deadline, covering both input frames and output.
/// No backend capability or welcome is available until KE3 is verified.
pub async fn authenticate<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R, writer: &mut W, credentials: &Credentials, binding: [u8; 32],
) -> Result<bool, Rejection> {
    let Some(bytes) = network::frame(reader, HELLO_LIMIT, "hello").await? else { return Ok(false); };
    let hello: Hello = network::decode(&bytes, HELLO_LIMIT, "hello")?;
    if hello.protocol != "mrc-gateway" { return Err(Rejection::new("hello", "wrong_protocol")); }
    if hello.version != VERSION { return Err(Rejection::new("hello", "unsupported_version")); }
    if hello.suite != SUITE { return Err(Rejection::new("hello", "unsupported_suite")); }
    let message = CredentialRequest::<Suite>::deserialize(&decode(&hello.ke1, KE1_BYTES)?)
        .map_err(|_| Rejection::new("hello", "invalid_pake_message"))?;
    let context = context(&binding);
    let params = ServerLoginParameters { context: Some(&context), identifiers: identifiers() };
    let login = ServerLogin::<Suite>::start(&mut OsRng, &credentials.setup,
        Some(credentials.record.clone()), message, CLIENT_ID, params.clone())
        .map_err(|_| Rejection::new("hello", "authentication_failed"))?;
    let ke2 = login.message.serialize();
    debug_assert_eq!(ke2.len(), KE2_BYTES);
    client::write(writer, &Challenge { protocol: "mrc-gateway".into(), version: VERSION,
        suite: SUITE.into(), ke2: encode(&ke2) }).await
        .map_err(|_| Rejection::new("hello", "transport_failed"))?;
    let bytes = network::frame(reader, HELLO_LIMIT, "hello").await?
        .ok_or_else(|| Rejection::new("hello", "authentication_incomplete"))?;
    let finish: Finish = network::decode(&bytes, HELLO_LIMIT, "hello")?;
    let message = CredentialFinalization::<Suite>::deserialize(&decode(&finish.ke3, KE3_BYTES)?)
        .map_err(|_| Rejection::new("hello", "invalid_pake_message"))?;
    let mut authenticated = login.state.finish(message, params)
        .map_err(|_| Rejection::new("hello", "authentication_failed"))?;
    authenticated.session_key.zeroize();
    Ok(true)
}
