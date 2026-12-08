//! Gateway control/authentication frame I/O, not a native command client.
use crate::failure::Failure;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
#[cfg(test)]
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt};

pub fn failure(code: &str) -> Failure { Failure { code: code.into() } }
#[cfg(test)]
pub fn trace() -> protocol::TraceId { uuid::Uuid::new_v4().to_string().parse().expect("UUID") }
#[cfg(test)]
pub async fn line<R: AsyncBufRead + Unpin>(reader: &mut R, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_until(b'\n', &mut bytes).await.map_err(|_| failure("connection_lost"))?;
    if bytes.len() > limit || bytes.last() != Some(&b'\n') { return Err(failure("invalid_frame")); }
    Ok(bytes)
}
pub async fn write<W: AsyncWrite + Unpin>(writer: &mut W, value: &impl serde::Serialize) -> Result<(), Failure> {
    let mut bytes = serde_json::to_vec(value).map_err(|_| failure("invalid_frame"))?;
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(20), writer.write_all(&bytes)).await
        .map_err(|_| failure("connection_lost"))?.map_err(|_| failure("connection_lost"))
}
