//! CLI-equivalent live Broker attachment. No polling, collection reads, retained
//! replay or model execution. Registration is established when a goal is opened,
//! never repeated as a precondition for sending each prompt.
use crate::session::NativeReader;
use crate::session::{self, Error, Events};
use protocol::{TraceId, output::{Kind, Selection, Target}, validation::Validate};
use mrc_wire_broker::broker;
use mrc_wire_host::host;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::task::JoinSet;

fn id() -> TraceId {
    uuid::Uuid::new_v4().to_string().parse().expect("UUID")
}
fn invalid() -> Error {
    Error::new("native_reply_invalid", false)
}
async fn broker_call(path: &Path, command: broker::Command) -> Result<broker::Reply, Error> {
    let request_id = id();
    let value = session::exchange(
        path,
        &broker::Request {
            protocol: broker::Protocol::MrcBroker,
            version: broker::VERSION,
            request_id,
            command,
        },
    )
    .await?;
    let response: broker::Response = serde_json::from_value(value).map_err(|_| invalid())?;
    response.validate().map_err(|_| invalid())?;
    if response.request_id != request_id {
        return Err(invalid());
    }
    match response.reply {
        broker::Reply::Error { code, .. } => Err(Error::new(code, false)),
        reply => Ok(reply),
    }
}
async fn host_call(path: &Path, command: host::Command) -> Result<host::Reply, Error> {
    let request_id = id();
    let trace_id = id();
    let value = session::exchange(
        path,
        &host::Request {
            protocol: host::HostProtocol::MrcHost,
            version: host::VERSION,
            request_id,
            trace_id,
            command,
        },
    )
    .await?;
    let response: host::Response = serde_json::from_value(value).map_err(|_| invalid())?;
    response.validate().map_err(|_| invalid())?;
    if response.request_id != request_id || response.trace_id != trace_id {
        return Err(invalid());
    }
    match response.reply {
        host::Reply::Error { code, .. } => Err(Error::new(code.as_str(), false)),
        reply => Ok(reply),
    }
}
async fn attach(path: &Path, target: &str) -> Result<NativeReader, Error> {
    let request_id = id();
    let mut reader = session::open(
        path,
        &broker::Request {
            protocol: broker::Protocol::MrcBroker,
            version: broker::VERSION,
            request_id,
            command: broker::Command::Attach {
                target_id: target.into(),
            },
        },
    )
    .await?;
    let value = tokio::time::timeout(Duration::from_secs(15), session::read(&mut reader))
        .await
        .map_err(|_| Error::new("output_attach_timeout", false))??;
    let response: broker::Response = serde_json::from_value(value).map_err(|_| invalid())?;
    response.validate().map_err(|_| invalid())?;
    if response.request_id != request_id {
        return Err(invalid());
    }
    match response.reply {
        broker::Reply::Attached { target_id } if target_id == target => Ok(reader),
        broker::Reply::Error { code, .. } => Err(Error::new(code, false)),
        _ => Err(invalid()),
    }
}
pub fn receiver(client: &str, session: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(client);
    hash.update([0]);
    hash.update(session);
    format!("phone.{:x}", hash.finalize())[..38].to_owned()
}
fn kinds() -> Vec<Kind> {
    vec![
        Kind::Diagnostic,
        Kind::Error,
        Kind::Warning,
        Kind::Text,
        Kind::Result,
        Kind::Lifecycle,
        Kind::Data,
    ]
}

/// Prefer one complete receiver. CLI's disjoint receiver group is the other
/// supported native layout. Never attach every arbitrary overlapping target.
fn active_targets(targets: &[Target], own: &str) -> Result<Vec<String>, Error> {
    if targets.iter().any(|t| t.id == own) {
        return Ok(vec![]);
    }
    if let Some(t) = targets.iter().find(|t| {
        t.select.components.is_empty()
            && t.select.surfaces.is_empty()
            && t.select.fields.is_empty()
            && kinds().iter().all(|k| t.select.kinds.contains(k))
    }) {
        return Ok(vec![t.id.clone()]);
    }
    if let Some(prefix) = targets.iter().find_map(|t| {
        t.id.strip_suffix(".answers")
            .filter(|p| p.starts_with("cli."))
    }) {
        let selected: Vec<_> = targets
            .iter()
            .filter(|t| t.id.starts_with(&format!("{prefix}.")))
            .map(|t| t.id.clone())
            .collect();
        if !selected.is_empty() {
            return Ok(selected);
        }
    }
    Err(Error::new("active_output_unavailable", false))
}

async fn pump(
    mut reader: NativeReader,
    target: String,
    allowed: Option<BTreeSet<TraceId>>,
    stream: TraceId,
    events: Events,
    host: PathBuf,
) -> Result<(), Error> {
    loop {
        // Deliberately no read/idle deadline. Minutes of silence are normal.
        let value = match session::read(&mut reader).await {
            Ok(value) => value,
            Err(error) => {
                // A borrowed receiver belongs to an existing invocation. Its owner
                // may delete it after exit; that must not end our live session.
                if let Some(ids) = &allowed {
                    let mut exited = true;
                    for invocation_id in ids {
                        exited &= matches!(host_call(&host,host::Command::Inspect{invocation_id:*invocation_id}).await,
                            Ok(host::Reply::Activity{activity,..}) if activity.state==host::ActivityState::Exited);
                    }
                    if exited {
                        return Ok(());
                    }
                }
                return Err(error);
            }
        };
        let record: protocol::output::Record =
            serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        record.validate().map_err(|_| invalid())?;
        if record.target_id != target {
            return Err(invalid());
        }
        if allowed
            .as_ref()
            .is_some_and(|ids| !ids.contains(&record.trace_id))
        {
            continue;
        }
        session::emit(&events, json!({"type":"data","id":stream,"record":value})).await?;
    }
}

/// Only transport/attachment availability failures have automatic recovery.
/// Invalid input, configuration, native products and domain rejections terminate.
pub fn recoverable(code: &str) -> bool {
    matches!(code,
        "route_unavailable" | "route_connect_timeout" | "native_write_failed"
        | "native_write_timeout" | "native_read_failed" | "native_connection_closed"
        | "native_reply_timeout" | "output_attach_timeout" | "endpoint_unavailable"
        | "registration_unavailable" | "output_closed")
}

pub fn validate_subscription(
    routes: &BTreeMap<String, PathBuf>,
    session_id: &str,
    client: &str,
) -> Result<broker::Request, Error> {
    uuid::Uuid::parse_str(client).map_err(|_| Error::new("receiver_invalid", false))?;
    let hp = routes
        .get("host")
        .ok_or_else(|| Error::new("host_route_missing", false))?;
    routes
        .get("broker")
        .ok_or_else(|| Error::new("broker_route_missing", false))?;
    let target = receiver(client, session_id);
    let host_path = hp.to_str().ok_or_else(invalid)?.to_owned();
    let registration = broker::Command::Register {
        target_id: target.clone(),
        host_socket: host_path,
        select: Selection {
            kinds: kinds(),
            ..Default::default()
        },
        scope: host::Scope::Session {
            session_id: session_id.into(),
        },
    };
    // Validate the session before provisioning an output receiver.
    let request = broker::Request {
        protocol: broker::Protocol::MrcBroker,
        version: broker::VERSION,
        request_id: id(),
        command: registration,
    };
    request
        .validate()
        .map_err(|_| Error::new("session_invalid", false))?;
    Ok(request)
}

pub async fn subscribe(
    routes: &BTreeMap<String, PathBuf>,
    stream: TraceId,
    session_id: &str,
    client: &str,
    events: &Events,
) -> Result<(), Error> {
    let request = validate_subscription(routes, session_id, client)?;
    let hp = &routes["host"];
    let bp = &routes["broker"];
    let target = receiver(client, session_id);
    let socket_path = match broker_call(
        bp,
        broker::Command::Open {
            target_id: target.clone(),
        },
    )
    .await?
    {
        broker::Reply::Opened {
            target_id,
            socket_path,
        } if target_id == target => socket_path,
        _ => return Err(invalid()),
    };
    let own = attach(bp, &target).await?;
    match broker_call(bp, request.command).await? {
        broker::Reply::Registered {
            target_id,
            socket_path: registered,
            ..
        } if target_id == target && registered == socket_path => {}
        _ => return Err(invalid()),
    }
    // Host freezes targets at admission. Attach the current interaction's
    // existing receiver as well when this phone first opens an already busy goal.
    let snapshot = host_call(
        hp,
        host::Command::SessionExecution {
            session_id: session_id.into(),
        },
    )
    .await?;
    let host::Reply::SessionExecution {
        session_id: returned,
        interactions,
        control_target,
        ..
    } = snapshot
    else {
        return Err(invalid());
    };
    if returned != session_id {
        return Err(invalid());
    }
    let mut borrowed: BTreeMap<String, BTreeSet<TraceId>> = BTreeMap::new();
    for activity in interactions {
        match host_call(
            hp,
            host::Command::Inspect {
                invocation_id: activity.invocation_id,
            },
        )
        .await?
        {
            host::Reply::Activity {
                activity: inspected,
                output_targets,
                ..
            } if inspected.invocation_id == activity.invocation_id => {
                if inspected.state == host::ActivityState::Exited {
                    continue;
                }
                for name in active_targets(&output_targets, &target)? {
                    borrowed
                        .entry(name)
                        .or_default()
                        .insert(activity.invocation_id);
                }
            }
            _ => return Err(invalid()),
        }
    }
    let mut readers = Vec::new();
    for (name, ids) in borrowed {
        readers.push((attach(bp, &name).await?, name, Some(ids)));
    }
    readers.push((own, target.clone(), None));
    session::emit(
        events,
        json!({"type":"ready","id":stream,"session_id":session_id,
        "receiver":target,"activity_id":control_target}),
    )
    .await?;
    let mut workers = JoinSet::new();
    for (reader, name, ids) in readers {
        workers.spawn(pump(reader, name, ids, stream, events.clone(), hp.clone()));
    }
    let result = loop {
        match workers.join_next().await {
            Some(Ok(Ok(()))) => continue,
            Some(Ok(Err(error))) => break Err(error),
            _ => break Err(Error::new("output_worker_failed", false)),
        }
    };
    workers.abort_all();
    while workers.join_next().await.is_some() {}
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_complete_receiver_prevents_duplicate_diagnostics() {
        let target = |name: &str| Target {
            id: name.into(),
            socket_path: "/tmp/fixture.sock".into(),
            producer_sockets: Default::default(),
            select: Selection {
                kinds: kinds(),
                ..Default::default()
            },
        };
        assert_eq!(
            active_targets(&[target("runtime-a"), target("runtime-b")], "own").unwrap(),
            vec!["runtime-a"]
        );
        assert!(
            active_targets(&[target("own"), target("runtime-a")], "own")
                .unwrap()
                .is_empty()
        );
        assert!(active_targets(&[], "own").is_err());
        assert_ne!(receiver("client", "a"), receiver("client", "b"));
    }

    #[tokio::test]
    async fn subscription_uses_sibling_targets_and_survives_borrowed_receiver_retirement() {
        use crate::{client, native_fixture::Listener};
        use tokio::io::BufReader;
        let directory = tempfile::tempdir().unwrap();
        let hp = directory.path().join("host");
        let bp = directory.path().join("broker");
        let mut host = Listener::bind(&hp).unwrap();
        let mut broker = Listener::bind(&bp).unwrap();
        let old = id();
        let new = id();
        let stream = id();
        let client_id = uuid::Uuid::new_v4().to_string();
        let own = receiver(&client_id, "session");
        let host_task = tokio::spawn(async move {
            let mut inspections = 0;
            loop {
                let (socket, _) = host.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let request: host::Request =
                    serde_json::from_value(session::read(&mut socket).await.unwrap()).unwrap();
                let activity = |exited| host::ActivityInfo {
                    invocation_id: old,
                    session_id: Some("session".into()),
                    state: if exited {
                        host::ActivityState::Exited
                    } else {
                        host::ActivityState::Running
                    },
                    result: if exited {
                        Some(host::ExitStatus {
                            exit_code: Some(0),
                            signal: None,
                            cancellation_requested: false,
                            uncertain: false,
                            code: None,
                        })
                    } else {
                        None
                    },
                    live_source: None,
                    mailbox_retirement: None,
                };
                let reply = match request.command {
                    host::Command::SessionExecution { .. } => host::Reply::SessionExecution {
                        session_id: "session".into(),
                        unit_id: Some(old),
                        interactions: vec![activity(false)],
                        control_target: Some(old),
                    },
                    host::Command::Inspect { invocation_id } => {
                        assert_eq!(invocation_id, old);
                        inspections += 1;
                        host::Reply::Activity {
                            activity: activity(inspections > 1),
                            execution: host::ExecutionInfo {
                                unit_id: Some(old),
                                coordinator: false,
                                order: 1,
                            },
                            output_targets: vec![Target {
                                id: "runtime-existing".into(),
                                socket_path: "/tmp/receiver".into(),
                                producer_sockets: Default::default(),
                                select: Selection {
                                    kinds: kinds(),
                                    ..Default::default()
                                },
                            }],
                            queued: false,
                        }
                    }
                    _ => panic!("Unexpected Host request"),
                };
                client::write(
                    socket.get_mut(),
                    &host::Response {
                        protocol: host::HostProtocol::MrcHost,
                        version: host::VERSION,
                        request_id: request.request_id,
                        trace_id: request.trace_id,
                        report_id: None,
                        reply,
                    },
                )
                .await
                .unwrap();
            }
        });
        let (attached, mut sockets) = tokio::sync::mpsc::channel(4);
        let broker_task = tokio::spawn(async move {
            let mut own_attached = false;
            loop {
                let (socket, _) = broker.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let request: broker::Request =
                    serde_json::from_value(session::read(&mut socket).await.unwrap()).unwrap();
                let mut attach = None;
                let reply = match request.command {
                    broker::Command::Open { target_id } => broker::Reply::Opened {
                        target_id,
                        socket_path: "/tmp/receiver".into(),
                    },
                    broker::Command::Attach { target_id } => {
                        if target_id.starts_with("phone.") {
                            own_attached = true;
                        }
                        attach = Some(target_id.clone());
                        broker::Reply::Attached { target_id }
                    }
                    broker::Command::Register {
                        target_id,
                        select,
                        scope,
                        ..
                    } => {
                        assert!(own_attached, "Attach before advertising");
                        assert_eq!(select.kinds, kinds());
                        assert!(
                            matches!(scope,host::Scope::Session{session_id} if session_id=="session")
                        );
                        broker::Reply::Registered {
                            target_id,
                            socket_path: "/tmp/receiver".into(),
                            reference: host::RegistrationRef {
                                socket_path: "/tmp/receiver".into(),
                                presence_id: id(),
                                registration_id: id(),
                            },
                        }
                    }
                    _ => panic!("No collection polling is allowed"),
                };
                client::write(
                    socket.get_mut(),
                    &broker::Response {
                        protocol: broker::Protocol::MrcBroker,
                        version: broker::VERSION,
                        request_id: request.request_id,
                        report_id: None,
                        reply,
                    },
                )
                .await
                .unwrap();
                if let Some(target) = attach {
                    attached.send((target, socket.into_inner())).await.unwrap();
                }
            }
        });
        let routes = BTreeMap::from([("host".into(), hp), ("broker".into(), bp)]);
        let (events, mut receive) = tokio::sync::mpsc::channel(8);
        let subscription = tokio::spawn(async move {
            subscribe(&routes, stream, "session", &client_id, &events).await
        });
        let ready = tokio::time::timeout(Duration::from_secs(3), receive.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready["type"], "ready");
        let mut channels = BTreeMap::new();
        for _ in 0..2 {
            let (name, socket) = sockets.recv().await.unwrap();
            channels.insert(name, socket);
        }
        let record = |target: &str, trace| json!({"protocol":"mrc-output","version":2,"target_id":target,"trace_id":trace,"timestamp_ms":1,"component":"mrc-tool-exec","instance_id":"fixture","kind":"data","surface":"shell.output","values":{"":{"event":"chunk","request_id":"shell","stream":"stdout","encoding":"utf8","offset":0,"data":"hello\n"}}});
        client::write(
            channels.get_mut("runtime-existing").unwrap(),
            &record("runtime-existing", old),
        )
        .await
        .unwrap();
        let output = receive.recv().await.unwrap();
        assert_eq!(output["record"]["surface"], "shell.output");
        assert_eq!(output["record"]["trace_id"], json!(old));
        // Runtime adapter deletes its own receiver after exit. Our registration stays.
        channels.remove("runtime-existing");
        client::write(channels.get_mut(&own).unwrap(), &record(&own, new))
            .await
            .unwrap();
        let output = receive.recv().await.unwrap();
        assert_eq!(output["record"]["trace_id"], json!(new));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!subscription.is_finished());
        subscription.abort();
        host_task.abort();
        broker_task.abort();
    }
}
