//! Untrusted network input: bounded frames, safe rejection facts and admission.
//! Never put input bytes or native error messages in a diagnostic.
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{io, sync::Arc, time::Duration};
use tokio::{io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt}, sync::{OwnedSemaphorePermit, Semaphore}};
use tokio_rustls::rustls;

pub const HELLO_LIMIT: usize = 4096;
pub const ESTABLISH_TIMEOUT: Duration = Duration::from_secs(10);
pub const INPUT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub struct Rejection {
    pub stage: &'static str,
    pub code: &'static str,
    pub facts: Value,
}
impl Rejection {
    pub fn new(stage: &'static str, code: &'static str) -> Self {
        Self { stage, code, facts: json!({}) }
    }
    pub fn io(stage: &'static str, error: &io::Error) -> Self {
        // rustls can wrap protocol failures in io::Error after establishment too.
        let tls = error.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>());
        let code = if tls.is_some() { "tls_failed" } else { "transport_failed" };
        let mut result = Self::new(stage, code);
        result.facts = json!({"io_kind": format!("{:?}", error.kind()),"os_error":error.raw_os_error()});
        if let Some(error) = tls {
            result.facts["tls_category"] = json!(match error {
                rustls::Error::DecryptError => "decrypt_error",
                rustls::Error::InvalidMessage(_) => "invalid_message",
                rustls::Error::InappropriateMessage {..} |
                rustls::Error::InappropriateHandshakeMessage {..} => "unexpected_message",
                rustls::Error::PeerIncompatible(_) => "peer_incompatible",
                rustls::Error::PeerMisbehaved(_) => "peer_misbehaved",
                rustls::Error::AlertReceived(_) => "peer_alert",
                _ => "tls_error",
            });
        }
        result
    }
}

/// None is clean EOF between frames. EOF inside a frame is a rejection.
/// The byte limit includes LF, matching the existing network contract.
pub async fn frame<R: AsyncBufRead + Unpin>(reader: &mut R, limit: usize, stage: &'static str)
    -> Result<Option<Vec<u8>>, Rejection>
{
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_until(b'\n', &mut bytes).await
        .map_err(|e| {let mut rejection=Rejection::io(stage,&e);rejection.facts["observed_bytes"]=json!(bytes.len());rejection})?;
    if bytes.len() > limit {
        let mut error = Rejection::new(stage, "frame_limit");
        error.facts = json!({"limit_bytes": limit,"observed_bytes":bytes.len()});
        return Err(error);
    }
    if bytes.is_empty() { return Ok(None); }
    if bytes.last() != Some(&b'\n') { let mut error=Rejection::new(stage,"truncated_frame");error.facts=json!({"observed_bytes":bytes.len()});return Err(error); }
    Ok(Some(bytes))
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8], limit: usize, stage: &'static str)
    -> Result<T, Rejection>
{
    let value = protocol::codec::decode_value_detailed(bytes, limit).map_err(|error| {
        let mut rejection = Rejection::new(stage, "invalid_json");
        // location() excludes the parser message, which can quote attacker input.
        rejection.facts = error.location();
        rejection
    })?;
    serde_json::from_value(value).map_err(|error| {
        let mut rejection = Rejection::new(stage, "invalid_shape");
        rejection.facts = json!({"category": format!("{:?}", error.classify())});
        rejection
    })
}

/// Reply to a clean TLS close with close_notify rather than an abrupt TCP EOF.
pub async fn close<W: AsyncWrite + Unpin>(writer: &mut W) -> Result<(), Rejection> {
    tokio::time::timeout(Duration::from_secs(20), writer.shutdown()).await
        .map_err(|_| Rejection::new("write", "close_timeout"))?
        .map_err(|error| Rejection::io("write", &error))
}

/// Separate pending establishment slots from established client slots. No global
/// attempt counter: unrelated bad traffic must not consume a minute of admission.
pub struct Admission {
    pending: Arc<Semaphore>,
    authenticated: Arc<Semaphore>,
}
pub struct Pending {
    _permit: OwnedSemaphorePermit,
    authenticated: Arc<Semaphore>,
}
impl Admission {
    pub fn new() -> Self {
        Self { pending: Arc::new(Semaphore::new(8)), authenticated: Arc::new(Semaphore::new(8)) }
    }
    pub fn pending(&self) -> Result<Pending, Rejection> {
        let permit = self.pending.clone().try_acquire_owned()
            .map_err(|_| Rejection::new("admission", "pending_capacity"))?;
        Ok(Pending { _permit: permit, authenticated: self.authenticated.clone() })
    }
}
impl Pending {
    pub fn authenticate(self) -> Result<OwnedSemaphorePermit, Rejection> {
        self.authenticated.clone().try_acquire_owned()
            .map_err(|_| Rejection::new("admission", "authenticated_capacity"))
        // self drops the pending permit on both success and failure.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Request;
    use super::HELLO_LIMIT as REQUEST_LIMIT;
    #[tokio::test]
    async fn framing_distinguishes_clean_close_truncation_and_limit() {
        for (bytes, expected) in [(b"".as_slice(), None), (b"{", Some("truncated_frame")), (b"1234\n", Some("frame_limit"))] {
            let mut reader = bytes;
            match expected {
                None => assert!(frame(&mut reader, 4, "request").await.unwrap().is_none()),
                Some(code) => assert_eq!(frame(&mut reader, 4, "request").await.unwrap_err().code, code),
            }
        }
        let mut reader = b"{}\n{}\n".as_slice();
        assert_eq!(frame(&mut reader, 3, "request").await.unwrap().unwrap(), b"{}\n");
        assert_eq!(frame(&mut reader, 3, "request").await.unwrap().unwrap(), b"{}\n");
    }
    #[test]
    fn rejected_json_and_shapes_never_retain_supplied_content() {
        for bytes in [b"{\"secret-do-not-log\":1,\"secret-do-not-log\":2}".as_slice(), b"\xff", b"{", b"{\"op\":\"secret-do-not-log\"}"] {
            let error = decode::<Request>(bytes, REQUEST_LIMIT, "request").err().unwrap();
            assert!(!format!("{error:?}").contains("secret-do-not-log"));
            assert!(matches!(error.code, "invalid_json" | "invalid_shape"));
        }
    }
    #[test]
    fn pending_and_authenticated_capacity_have_independent_lifetimes() {
        let admission = Admission::new();
        let first = admission.pending().unwrap().authenticate().unwrap();
        let pending: Vec<_> = (0..8).map(|_| admission.pending().unwrap()).collect();
        assert_eq!(admission.pending().err().unwrap().code, "pending_capacity");
        // A pending flood cannot consume the remaining authenticated capacity.
        let mut authenticated: Vec<_> = pending.into_iter().take(7).map(|p| p.authenticate().unwrap()).collect();
        assert_eq!(admission.pending().unwrap().authenticate().err().unwrap().code, "authenticated_capacity");
        drop(first);
        authenticated.push(admission.pending().unwrap().authenticate().unwrap());
        drop(authenticated);
        assert_eq!(admission.pending.available_permits(), 8);
        assert_eq!(admission.authenticated.available_permits(), 8);
    }
}
