//! Receiver-owner Host control. Desired declarations and recovery scheduling belong to callers.
use protocol::{TraceId, validation::Validate};
use mrc_wire_host::host;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

// Validate and encode before risking a mutation: local errors must not retire
// healthy presence or withdraw unrelated receiver registrations.
fn prepare_request(command: host::Command) -> io::Result<(TraceId, TraceId, Vec<u8>)> {
    let trace_id = uuid::Uuid::new_v4().to_string().parse().expect("UUID");
    let request = host::Request {
        request_id:uuid::Uuid::new_v4().to_string().parse().expect("UUID"),protocol: host::HostProtocol::MrcHost,
        version: host::VERSION,
        trace_id,
        command,
    };
    request.validate().map_err(io::Error::other)?;
    let mut bytes = protocol::codec::encode(&request, host::MAX_REQUEST).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok((trace_id, request.request_id, bytes))
}

async fn connect_request(
    path: &Path,
    (trace_id, request_id, mut bytes): (TraceId, TraceId, Vec<u8>),
) -> io::Result<(host::Reply, UnixStream)> {
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut stream = UnixStream::connect(path).await?;
        stream.write_all(&bytes).await?;
        let mut reader = BufReader::new(stream);
        bytes.clear();
        (&mut reader)
            .take(host::MAX_RESPONSE as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .await?;
        if bytes.last() != Some(&b'\n') {
            return Err(io::Error::other("incomplete Host reply"));
        }
        let response: host::Response =
            protocol::codec::decode(&bytes, host::MAX_RESPONSE).map_err(io::Error::other)?;
        if response.trace_id != trace_id || response.request_id != request_id {
            return Err(io::Error::other("Host reply trace mismatch"));
        }
        if !reader.buffer().is_empty() {
            return Err(io::Error::other("unexpected trailing Host data"));
        }
        Ok((response.reply, reader.into_inner()))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Host control timed out"))?
}

/// One-shot control RPC. Presence acquisition must retain its connection instead.
pub async fn request(path: &Path, command: host::Command) -> io::Result<host::Reply> {
    if matches!(command, host::Command::AcquirePresence {}) {
        return Err(io::Error::other(
            "presence acquisition requires a retained connection",
        ));
    }
    connect_request(path, prepare_request(command)?).await.map(|(reply, _)| reply)
}
fn unexpected(reply: host::Reply) -> io::Error {
    match reply {
        host::Reply::Error { code, uncertain } => {
            io::Error::other(format!("Host: {code} (uncertain: {uncertain})"))
        }
        _ => io::Error::other("unexpected Host presence/registration reply"),
    }
}

/// One held-open connection owns all registrations. Dropping this value closes
/// presence even if explicit cleanup cannot reach Host. No heartbeat traffic.
pub struct Presence {
    host: PathBuf,
    id: Option<TraceId>,
    connection: Option<UnixStream>,
    registered: BTreeMap<String, (host::Registration, host::RegistrationRef)>,
}
impl Presence {
    pub fn new(host: PathBuf) -> Self {
        Self {
            host,
            id: None,
            connection: None,
            registered: BTreeMap::new(),
        }
    }
    fn retire(&mut self) {
        self.connection = None;
        self.id = None;
        self.registered.clear();
    }
    /// Only checks the local descriptor while connected. On EOF/error, reconnect;
    /// callers then re-advertise their complete desired state through register().
    pub async fn maintain(&mut self) -> io::Result<()> {
        if let Some(stream) = &self.connection {
            let mut byte = [0];
            if matches!(stream.try_read(&mut byte), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
            {
                return Ok(());
            }
            self.retire();
        }
        self.retire();
        let (reply, stream) =
            connect_request(&self.host, prepare_request(host::Command::AcquirePresence {})?).await?;
        match reply {
            host::Reply::Presence { presence_id } => {
                self.id = Some(presence_id);
                self.connection = Some(stream);
                Ok(())
            }
            reply => Err(unexpected(reply)),
        }
    }
    /// Force the next advertisement of this socket to reach Host, for explicit
    /// re-registration after a dependent submission was refused.
    pub fn invalidate(&mut self, socket_path: &str) {
        self.registered.remove(socket_path);
    }
    pub async fn register(
        &mut self,
        registration: host::Registration,
    ) -> io::Result<host::RegistrationRef> {
        // Retry only a definite presence-lost reply, never an ambiguous change.
        for _ in 0..2 {
            self.maintain().await?;
            if let Some((current, reference)) =
                self.registered.get(&registration.target.socket_path)
                && current == &registration
            {
                return Ok(reference.clone());
            }
            let presence_id = self.id.expect("connected presence");
            let prepared = prepare_request(host::Command::Register {
                presence_id,
                registration: registration.clone(),
            })?;
            let connection = self.connection.take();
            let reply = match connect_request(&self.host, prepared).await {
                Ok((reply, _)) => reply,
                Err(error) => {
                    // Unknown generation: close the whole owner connection rather
                    // than keeping an unacknowledged declaration alive.
                    self.retire();
                    return Err(error);
                }
            };
            match reply {
                host::Reply::Registered { reference }
                    if reference.presence_id == presence_id
                        && reference.socket_path == registration.target.socket_path =>
                {
                    self.connection = connection;
                    self.registered.insert(
                        reference.socket_path.clone(),
                        (registration.clone(), reference.clone()),
                    );
                    return Ok(reference);
                }
                host::Reply::Error {
                    code,
                    uncertain: false,
                } if code.as_str() == "presence_lost" => self.retire(),
                reply @ host::Reply::Error { uncertain: false, .. } => {
                    // A definite refusal changed nothing at Host. Keep the owner
                    // and its other specs; the caller handles this declaration.
                    self.connection = connection;
                    return Err(unexpected(reply));
                }
                reply => {
                    self.retire();
                    return Err(unexpected(reply));
                }
            }
        }
        Err(io::Error::other("Host presence repeatedly lost"))
    }
    pub async fn unregister(&mut self, reference: host::RegistrationRef) -> io::Result<()> {
        let prepared = prepare_request(host::Command::Unregister {
            reference: reference.clone(),
        })?;
        let own = self.id == Some(reference.presence_id);
        // Cancellation of a mutation closes presence as for register(). A stale
        // reference belonging to an old presence cannot affect the new connection.
        let connection = if own { self.connection.take() } else { None };
        let result = connect_request(&self.host, prepared).await.map(|(reply, _)| reply);
        match result {
            Ok(host::Reply::Unregistered {}) => {}
            Ok(host::Reply::Error {
                code,
                uncertain: false,
            }) if code.as_str() == "registration_missing" => {}
            Ok(host::Reply::Error { code, uncertain: false })
                if code.as_str() != "presence_lost" =>
            {
                if own {
                    self.connection = connection;
                }
                return Err(unexpected(host::Reply::Error { code, uncertain: false }));
            }
            other => {
                if own {
                    self.retire();
                }
                return Err(match other {
                    Ok(reply) => unexpected(reply),
                    Err(error) => error,
                });
            }
        }
        if own {
            self.connection = connection;
        }
        if self
            .registered
            .get(&reference.socket_path)
            .is_some_and(|(_, current)| current == &reference)
        {
            self.registered.remove(&reference.socket_path);
        }
        Ok(())
    }
    pub async fn release(&mut self) -> io::Result<()> {
        let id = self.id;
        // Take ownership before awaiting: cancellation or an RPC error still drops
        // the held connection. Explicit release also acknowledges withdrawal.
        let connection = self.connection.take();
        self.retire();
        let result = if let Some(presence_id) = id {
            match request(&self.host, host::Command::ReleasePresence { presence_id }).await {
                Ok(host::Reply::PresenceReleased {}) => Ok(()),
                Ok(reply) => Err(unexpected(reply)),
                Err(error) => Err(error),
            }
        } else {
            Ok(())
        };
        drop(connection);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;
    async fn receive(listener: &UnixListener) -> (host::Request, UnixStream) {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut bytes = Vec::new();
        reader.read_until(b'\n', &mut bytes).await.unwrap();
        let request = protocol::codec::decode(&bytes, host::MAX_REQUEST).unwrap();
        (request, reader.into_inner())
    }
    async fn reply(stream: &mut UnixStream, request: &host::Request, reply: host::Reply) {
        let response = host::Response {request_id:request.request_id,report_id:matches!(&reply,host::Reply::Error{..}).then(||uuid::Uuid::new_v4().to_string()),protocol: host::HostProtocol::MrcHost,
            version: host::VERSION,
            trace_id: request.trace_id,
            reply,
        };
        let mut bytes = protocol::codec::encode(&response, host::MAX_RESPONSE).unwrap();
        bytes.push(b'\n');
        stream.write_all(&bytes).await.unwrap();
    }
    fn presence(id: TraceId) -> host::Reply {
        host::Reply::Presence { presence_id: id }
    }
    #[tokio::test]
    async fn lost_register_reply_retires_the_shared_owner_before_reacquiring() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let old = uuid::Uuid::new_v4().to_string().parse().unwrap();
        let new = uuid::Uuid::new_v4().to_string().parse().unwrap();
        let server = tokio::spawn(async move {
            let (request, mut presence_stream) = receive(&listener).await;
            assert!(matches!(request.command, host::Command::AcquirePresence {}));
            reply(&mut presence_stream, &request, presence(old)).await;
            let (request, stream) = receive(&listener).await;
            assert!(
                matches!(request.command,host::Command::Register{presence_id,..} if presence_id==old)
            );
            // Host accepted the change but its acknowledgement was lost.
            drop(stream);
            assert_eq!(presence_stream.read(&mut [0]).await.unwrap(), 0);
            let (request, mut stream) = receive(&listener).await;
            assert!(matches!(request.command, host::Command::AcquirePresence {}));
            reply(&mut stream, &request, presence(new)).await;
        });
        let mut owner = Presence::new(path);
        let registration = host::Registration {
            target: protocol::output::Target {
                producer_sockets:Default::default(), id: "test".into(),
                socket_path: "/tmp/test.sock".into(),
                select: protocol::output::Selection {
                    kinds: vec![protocol::output::Kind::Data],
                    ..Default::default()
                },
            },
            scope: host::Scope::All,
        };
        assert!(owner.register(registration).await.is_err());
        assert!(owner.id.is_none());
        owner.maintain().await.unwrap();
        assert_eq!(owner.id, Some(new));
        server.await.unwrap();
    }
    fn declaration() -> host::Registration {
        host::Registration {
            target: protocol::output::Target {
                producer_sockets:Default::default(), id: "test".into(),
                socket_path: "/tmp/test.sock".into(),
                select: protocol::output::Selection {
                    kinds: vec![protocol::output::Kind::Data],
                    ..Default::default()
                },
            },
            scope: host::Scope::All,
        }
    }
    #[tokio::test]
    async fn definite_rejections_preserve_presence_and_other_acknowledged_specs() {
        for code in ["conflict", "response_limit", "invalid_request"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("host.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let id = uuid::Uuid::new_v4().to_string().parse().unwrap();
            let server = tokio::spawn(async move {
                let (request, mut connection) = receive(&listener).await;
                reply(&mut connection, &request, presence(id)).await;
                let (request, mut stream) = receive(&listener).await;
                let reference = host::RegistrationRef {
                    presence_id: id,
                    registration_id: request.trace_id,
                    socket_path: declaration().target.socket_path,
                };
                reply(&mut stream, &request, host::Reply::Registered { reference }).await;
                // Reject both a new socket and a replacement of an existing spec.
                for _ in 0..2 {
                    let (request, mut stream) = receive(&listener).await;
                    assert!(matches!(request.command, host::Command::Register { presence_id, .. } if presence_id == id));
                    reply(&mut stream, &request, host::Reply::Error {
                        code: code.parse().unwrap(), uncertain: false,
                    }).await;
                }
                // An individual unregister refusal must also leave presence alone.
                let (request, mut stream) = receive(&listener).await;
                assert!(matches!(request.command, host::Command::Unregister { .. }));
                reply(&mut stream, &request, host::Reply::Error {
                    code: code.parse().unwrap(), uncertain: false,
                }).await;
                let (request, mut stream) = receive(&listener).await;
                assert!(matches!(request.command, host::Command::ReleasePresence { presence_id } if presence_id == id));
                reply(&mut stream, &request, host::Reply::PresenceReleased {}).await;
                assert_eq!(connection.read(&mut [0]).await.unwrap(), 0);
            });
            let mut owner = Presence::new(path);
            let reference = owner.register(declaration()).await.unwrap();
            let mut new = declaration();
            new.target.socket_path = "/tmp/other.sock".into();
            let mut changed = declaration();
            changed.scope = host::Scope::Session { session_id: "other".into() };
            for rejected in [new, changed] {
                assert!(owner.register(rejected).await.unwrap_err().to_string().contains(code));
                assert_eq!(owner.id, Some(id));
                assert!(owner.connection.is_some());
                assert_eq!(owner.register(declaration()).await.unwrap(), reference);
                assert_eq!(owner.registered.len(), 1);
            }
            assert!(owner.unregister(reference.clone()).await.unwrap_err().to_string().contains(code));
            assert_eq!(owner.register(declaration()).await.unwrap(), reference);
            owner.release().await.unwrap();
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn local_validation_failure_does_not_close_presence_or_send_a_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let id = uuid::Uuid::new_v4().to_string().parse().unwrap();
        let server = tokio::spawn(async move {
            let (request, mut connection) = receive(&listener).await;
            reply(&mut connection, &request, presence(id)).await;
            let (request, mut stream) = receive(&listener).await;
            let reference = host::RegistrationRef {
                presence_id: id, registration_id: request.trace_id,
                socket_path: declaration().target.socket_path,
            };
            reply(&mut stream, &request, host::Reply::Registered { reference }).await;
            let (request, mut stream) = receive(&listener).await;
            assert!(matches!(request.command, host::Command::ReleasePresence { presence_id } if presence_id == id));
            reply(&mut stream, &request, host::Reply::PresenceReleased {}).await;
            assert_eq!(connection.read(&mut [0]).await.unwrap(), 0);
        });
        let mut owner = Presence::new(path);
        let reference = owner.register(declaration()).await.unwrap();
        let mut invalid = declaration();
        invalid.target.socket_path = "relative.sock".into();
        assert!(owner.register(invalid).await.is_err());
        let mut invalid_ref = reference.clone();
        invalid_ref.socket_path = "relative.sock".into();
        assert!(owner.unregister(invalid_ref).await.is_err());
        assert_eq!(owner.id, Some(id));
        assert!(owner.connection.is_some());
        assert_eq!(owner.register(declaration()).await.unwrap(), reference);
        owner.release().await.unwrap();
        server.await.unwrap();
    }
    #[tokio::test]
    async fn idle_reconciliation_has_no_wire_traffic_or_generation_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let id = uuid::Uuid::new_v4().to_string().parse().unwrap();
        let server = tokio::spawn(async move {
            let (request, mut connection) = receive(&listener).await;
            reply(&mut connection, &request, presence(id)).await;
            let (request, mut stream) = receive(&listener).await;
            let reference = host::RegistrationRef {
                presence_id: id,
                registration_id: request.trace_id,
                socket_path: "/tmp/test.sock".into(),
            };
            reply(&mut stream, &request, host::Reply::Registered { reference }).await;
            drop(stream);
            assert!(
                tokio::time::timeout(Duration::from_millis(80), listener.accept())
                    .await
                    .is_err()
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(30), connection.read(&mut [0]))
                    .await
                    .is_err()
            );
            assert_eq!(connection.read(&mut [0]).await.unwrap(), 0);
        });
        let mut owner = Presence::new(path);
        let reference = owner.register(declaration()).await.unwrap();
        for _ in 0..5 {
            owner.maintain().await.unwrap();
            assert_eq!(owner.register(declaration()).await.unwrap(), reference);
        }
        tokio::time::sleep(Duration::from_millis(140)).await;
        drop(owner);
        server.await.unwrap();
    }
    #[tokio::test]
    async fn cancelled_registration_closes_presence_instead_of_leaving_unknown_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let id = uuid::Uuid::new_v4().to_string().parse().unwrap();
        let server = tokio::spawn(async move {
            let (request, mut connection) = receive(&listener).await;
            reply(&mut connection, &request, presence(id)).await;
            let (request, _stream) = receive(&listener).await;
            assert!(matches!(request.command, host::Command::Register { .. }));
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), connection.read(&mut [0]))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
        });
        let mut owner = Presence::new(path);
        assert!(
            tokio::time::timeout(Duration::from_millis(60), owner.register(declaration()))
                .await
                .is_err()
        );
        assert!(owner.connection.is_none());
        server.await.unwrap();
    }
}
