//! Client preparation of Broker-owned producer addresses. No tunnel lifecycle here.
use crate::adapter::Failure;
use mrc_wire_broker::broker;
use protocol::{interfaces::ssh, output::Target, validation::Validate};
use std::{collections::BTreeMap, path::Path};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};
use tokio_util::sync::CancellationToken;

pub async fn prepare(
    targets: &mut [Target],
    locations: &BTreeMap<String, ssh::Connection>,
    broker_path: Option<&Path>,
    cancel: &CancellationToken,
) -> Result<(), Failure> {
    for target in targets {
        for (component, connection) in locations {
            if !target.select.components.is_empty() && !target.select.components.contains(component)
            {
                continue;
            }
            let path = broker_path.ok_or_else(|| Failure::invalid("output_provisioning","config.output_broker","Selected remote Output requires a Broker control socket"))?;
            let operation = async {
                let mut stream = UnixStream::connect(path)
                    .await
                    .map_err(|error| Failure::new("dependency_error").native(&error))?;
                let request = broker::Request {
                    request_id:uuid::Uuid::new_v4().to_string().parse().expect("UUID"),protocol: broker::Protocol::MrcBroker,
                    version: broker::VERSION,
                    command: broker::Command::Route {
                        target_id: target.id.clone(),
                        socket_path: target.socket_path.clone(),
                        connection: connection.clone(),
                    },
                };
                request
                    .validate()
                    .map_err(|error| Failure::invalid("output_provisioning","route_request","The Broker route request is invalid").native(&error))?;
                let mut bytes = protocol::codec::encode(&request, broker::MAX_CONTROL)
                    .map_err(|_| Failure::new("input_limit"))?;
                bytes.push(b'\n');
                stream
                    .write_all(&bytes)
                    .await
                    .map_err(|error| Failure::uncertain("dependency_error").native(&error))?;
                let mut bytes = Vec::new();
                BufReader::new(stream)
                    .take(broker::MAX_RESPONSE as u64 + 1)
                    .read_until(b'\n', &mut bytes)
                    .await
                    .map_err(|error| Failure::uncertain("dependency_error").native(&error))?;
                if bytes.last() != Some(&b'\n') {
                    return Err(Failure::uncertain("dependency_error"));
                }
                let response: broker::Response =
                    protocol::codec::decode(&bytes, broker::MAX_RESPONSE)
                        .map_err(|error| Failure::uncertain("dependency_error").native(&error))?;
                if response.request_id!=request.request_id{return Err(Failure::uncertain("dependency_error"));}
                match response.reply {
                    broker::Reply::Exposed {
                        target_id,
                        socket_path,
                        ..
                    } if target_id == target.id => Ok(socket_path),
                    broker::Reply::Error { code, effects_uncertain } => {
                        let mut failure = if effects_uncertain {Failure::uncertain("dependency_error")}
                            else {Failure::new("dependency_error")};
                        failure.causes=response.report_id.into_iter().collect();
                        failure.details = Some(
                            serde_json::json!({"stage":"output_provisioning","target_id":target.id,"component":component,"broker_code":code}),
                        );
                        Err(failure)
                    }
                    _ => Err(Failure::uncertain("dependency_error")),
                }
            };
            let path = tokio::select! {
                _=cancel.cancelled()=>return Err(Failure::uncertain("cancelled")),
                result=tokio::time::timeout(std::time::Duration::from_secs(60),operation)=>result.map_err(|error|Failure::uncertain("dependency_error").native(&error))??,
            };
            target.producer_sockets.insert(component.clone(), path);
        }
        target
            .validate()
            .map_err(|error| Failure::new("dependency_error").native(&error))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn target() -> Target {
        serde_json::from_value(
            json!({"id":"receiver","socket_path":"/local.sock","select":{"kinds":["diagnostic"]}}),
        )
        .unwrap()
    }
    fn connection() -> ssh::Connection {
        ssh::Connection {
            ssh_binary: "/usr/bin/ssh".into(),
            destination: "test".into(),
            config_file: "/test-config".into(),
        }
    }
    #[tokio::test]
    async fn local_only_needs_no_broker_and_unselected_remote_needs_no_export() {
        let mut targets = vec![target()];
        prepare(
            &mut targets,
            &BTreeMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        targets[0].select.components = vec!["mrc-run".into()];
        prepare(
            &mut targets,
            &BTreeMap::from([("mrc-turn".into(), connection())]),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(targets[0].producer_sockets.is_empty());
    }
    #[tokio::test]
    async fn selected_remote_without_broker_is_rejected() {
        assert!(
            prepare(
                &mut [target()],
                &BTreeMap::from([("mrc-turn".into(), connection())]),
                None,
                &CancellationToken::new()
            )
            .await
            .is_err()
        );
    }
    #[tokio::test]
    async fn broker_allocated_address_is_correlated_and_keeps_receiver_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broker");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            for component in ["mrc-execute", "mrc-turn"] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                let req: broker::Request =
                    protocol::codec::decode(line.as_bytes(), broker::MAX_CONTROL).unwrap();
                assert!(
                    matches!(req.command,broker::Command::Route{ref target_id,ref socket_path,..} if target_id=="receiver"&&socket_path=="/local.sock")
                );
                let response = broker::Response {request_id:req.request_id,report_id:None,protocol: broker::Protocol::MrcBroker,
                    version: broker::VERSION,
                    reply: broker::Reply::Exposed {
                        target_id: "receiver".into(),
                        export_id: "allocated".into(),
                        socket_path: format!("/remote/{component}.sock"),
                    },
                };
                let mut bytes = serde_json::to_vec(&response).unwrap();
                bytes.push(b'\n');
                reader.get_mut().write_all(&bytes).await.unwrap();
            }
        });
        let mut targets = vec![target()];
        prepare(
            &mut targets,
            &BTreeMap::from([
                ("mrc-turn".into(), connection()),
                ("mrc-execute".into(), connection()),
            ]),
            Some(&path),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(targets[0].socket_path, "/local.sock");
        assert_eq!(targets[0].producer_sockets.len(), 2);
        assert_eq!(
            targets[0].producer_sockets["mrc-turn"],
            "/remote/mrc-turn.sock"
        );
    }
}

#[cfg(test)]
mod rejection_tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    async fn broker_rejection_and_lost_or_miscorrelated_ack_never_produce_a_route() {
        for (reply, uncertain) in [
            (
                Some(json!({"type":"error","code":"export_unavailable","effects_uncertain":false})),
                false,
            ),
            (
                Some(json!({"type":"error","code":"export_unavailable","effects_uncertain":true})),
                true,
            ),
            (
                Some(
                    json!({"type":"exposed","target_id":"wrong","export_id":"id","socket_path":"/remote.sock"}),
                ),
                true,
            ),
            (None, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("broker");
            let listener = tokio::net::UnixListener::bind(&path).unwrap();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                if let Some(reply) = reply {
                    let request: broker::Request = serde_json::from_str(&line).unwrap();
                    let response =
                        json!({"protocol":"mrc-broker","version":broker::VERSION,"request_id":request.request_id,"report_id":"12345678-1234-4234-8234-123456789abc","reply":reply});
                    reader
                        .get_mut()
                        .write_all((response.to_string() + "\n").as_bytes())
                        .await
                        .unwrap();
                }
            });
            let mut targets:Vec<Target>=serde_json::from_value(json!([{"id":"receiver","socket_path":"/local.sock","select":{"kinds":["diagnostic"]}}])).unwrap();
            let locations=serde_json::from_value(json!({"mrc-execute":{"ssh_binary":"/usr/bin/ssh","config_file":"/config","destination":"server1"}})).unwrap();
            let failure = prepare(
                &mut targets,
                &locations,
                Some(&path),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
            server.await.unwrap();
            assert_eq!(failure.uncertain, uncertain);
            assert!(targets[0].producer_sockets.is_empty());
        }
    }
}
