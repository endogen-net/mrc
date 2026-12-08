//! Public read-only Gate control client. No service startup or provisioning.
use protocol::interfaces::runtime_gate::*;
use std::{io, path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

/// One correlated ping, bounded in bytes and total time (including connect).
/// Success proves only control-protocol responsiveness, not tool availability.
pub async fn ping(path: &Path) -> io::Result<()> {
    ping_with_timeout(path, Duration::from_secs(IO_SECONDS)).await
}

async fn ping_with_timeout(path: &Path, deadline: Duration) -> io::Result<()> {
    socket(path).map_err(io::Error::other)?;
    let operation = async {
        let id = mrc_reporting::fresh_id();
        let request = ControlRequest {
            protocol: ControlProtocol::Gate,
            version: 2,
            id: id.clone(),
            command: ControlCommand::Ping {},
        };
        let mut bytes =
            protocol::codec::encode(&request, CONTROL_BYTES).map_err(io::Error::other)?;
        bytes.push(b'\n');
        let mut stream = UnixStream::connect(path).await?;
        stream.write_all(&bytes).await?;
        let mut bytes = Vec::new();
        BufReader::new(stream)
            .take(CONTROL_BYTES as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .await?;
        if bytes.last() != Some(&b'\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete Gate ping reply",
            ));
        }
        let reply: ControlReply =
            protocol::codec::decode(&bytes, CONTROL_BYTES).map_err(io::Error::other)?;
        if reply.id != id || !matches!(reply.result, ControlResult::Pong {}) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected Gate ping reply",
            ));
        }
        Ok(())
    };
    tokio::time::timeout(deadline, operation)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Gate ping timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn validates_reply_and_correlation() {
        for variant in ["pong", "wrong_id", "wrong_result", "malformed", "oversized"] {
            let path =
                std::env::temp_dir().join(format!("gate-ping-{}", mrc_reporting::fresh_id()));
            let listener = UnixListener::bind(&path).unwrap();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut bytes = Vec::new();
                stream.read_until(b'\n', &mut bytes).await.unwrap();
                let request: ControlRequest =
                    protocol::codec::decode(&bytes, CONTROL_BYTES).unwrap();
                assert!(matches!(request.command, ControlCommand::Ping {}));
                let reply = ControlReply {
                    report_id: None,
                    protocol: ControlProtocol::Gate,
                    version: 2,
                    id: if variant == "wrong_id" {
                        mrc_reporting::fresh_id()
                    } else {
                        request.id
                    },
                    result: if variant == "wrong_result" {
                        ControlResult::Released {}
                    } else {
                        ControlResult::Pong {}
                    },
                };
                let mut bytes = match variant {
                    "malformed" => b"{}".to_vec(),
                    "oversized" => vec![b'x'; CONTROL_BYTES + 1],
                    _ => protocol::codec::encode(&reply, CONTROL_BYTES).unwrap(),
                };
                bytes.push(b'\n');
                let _ = stream.get_mut().write_all(&bytes).await;
            });
            assert_eq!(ping(&path).await.is_ok(), variant == "pong", "{variant}");
            server.await.unwrap();
            std::fs::remove_file(path).unwrap();
        }
    }

    #[tokio::test]
    async fn missing_and_silent_endpoints_are_bounded() {
        let path = std::env::temp_dir().join(format!("gate-ping-{}", mrc_reporting::fresh_id()));
        assert!(ping(&path).await.is_err());
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        assert_eq!(
            ping_with_timeout(&path, Duration::from_millis(30))
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        server.abort();
        std::fs::remove_file(path).unwrap();
    }
}
