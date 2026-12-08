//! Broker-owned advertisement coordination. Selection semantics stay in Wire/producers.
use protocol::{
    interfaces::host,
    output::{Selection, Target},
    validation::Validate,
};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Advertisement {
    pub host_socket: String,
    pub select: Selection,
    pub scope: host::Scope,
}
impl Advertisement {
    pub fn validate(&self, id: &str, path: &str) -> io::Result<()> {
        protocol::interfaces::runtime_gate::socket(Path::new(&self.host_socket))
            .map_err(io::Error::other)?;
        self.registration(id, path)
            .validate()
            .map_err(io::Error::other)
    }
    fn registration(&self, id: &str, path: &str) -> host::Registration {
        host::Registration {
            target: Target {
                producer_sockets:Default::default(), id: id.into(),
                socket_path: path.into(),
                select: self.select.clone(),
            },
            scope: self.scope.clone(),
        }
    }
}

use crate::{Shared, endpoints, restore};
use protocol::interfaces::broker::Reply;
/// Serialized with explicit changes: an older reconciliation must never overwrite
/// a newer selection, or re-register an endpoint being deleted.
async fn reconcile_one(state: &Shared, id: &str, force: bool) -> io::Result<()> {
    let (definition, path) = {
        let mut s = state.lock().expect("state");
        let Some(d) = s.definitions.get(id).cloned() else {
            return Ok(());
        };
        let path = endpoints::path(&s.directory, id);
        if !d.deleting {
            restore(&mut s, id)?;
        }
        (d, path)
    };
    if let Some(a) = &definition.advertisement {
        let owner = {
            let mut s = state.lock().expect("state");
            s.presences.entry(a.host_socket.clone()).or_insert_with(||
                std::sync::Arc::new(tokio::sync::Mutex::new(output_registration::Presence::new(a.host_socket.clone().into())))
            ).clone()
        };
        let mut owner = owner.lock().await;
        if definition.deleting {
            let reference = state.lock().expect("state").references.get(id).cloned();
            if let Some(reference) = reference { owner.unregister(reference).await?; }
        } else {
            if force { owner.invalidate(&path); }
            let reference = owner.register(a.registration(id, &path)).await?;
            state.lock().expect("state").references.insert(id.into(), reference);
        }
    }
    if definition.deleting {
        let export_ids = state
            .lock()
            .expect("state")
            .exports
            .iter()
            .filter(|(_, e)| e.target_id == id)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for export_id in export_ids {
            let mut export = state
                .lock()
                .expect("state")
                .exports
                .remove(&export_id)
                .expect("owned export");
            if let Some(forward) = &mut export.forward
                && let Err(error) = forward.stop().await
            {
                state
                    .lock()
                    .expect("state")
                    .exports
                    .insert(export_id, export);
                return Err(error);
            }
        }
        let unused_owner = {
        let mut s = state.lock().expect("state");
        if let Some(t) = s.targets.remove(id) {
            t.live.close();
            t.collection.close();
            t.listener.abort();
            endpoints::remove_owned(Path::new(&path), t.identity)?;
        } else if endpoints::identity(Path::new(&path)).is_ok() {
            // On restart we do not own a listener yet. Refuse to delete a live foreign one.
            let (listener, owned) = endpoints::bind(Path::new(&path))?;
            drop(listener);
            endpoints::remove_owned(Path::new(&path), owned)?;
        }
        let mut updated = s.definitions.clone();
        updated.remove(id);
        endpoints::save(&s.directory, &updated)?;
        s.definitions = updated;
        s.references.remove(id);
        definition.advertisement.as_ref().and_then(|a| {
            let used=s.definitions.values().any(|d|d.advertisement.as_ref().is_some_and(|other|other.host_socket==a.host_socket));
            if used {None} else {s.presences.remove(&a.host_socket)}
        })
        };
        if let Some(owner)=unused_owner && let Err(error)=owner.lock().await.release().await {
            crate::report_io("registration_failed",&error,serde_json::json!({"phase":"unused presence cleanup failed"}).as_object().unwrap().clone());
        }
    }
    Ok(())
}
pub(crate) async fn configure(
    state: &Shared,
    id: &str,
    advertisement: Option<Advertisement>,
    deleting: bool,
    expected_collection:Option<protocol::TraceId>,
) -> Reply {
    let coordination = state.lock().expect("state").coordination.clone();
    let _guard = coordination.lock().await;
    let mut identity_refused=false;
    let prepared = (|| -> io::Result<(String, Option<String>)> {
        let mut s = state.lock().expect("state");
        let path = endpoints::path(&s.directory, id);
        if let Some(expected)=expected_collection {
            if s.definitions.contains_key(id)&&s.targets.get(id).and_then(|t|t.collection.info()).is_none_or(|c|c.collection_id!=expected){identity_refused=true;return Err(io::Error::other("collection identity changed or unavailable"));}
        }
        if let Some(existing) = s.definitions.get(id) {
            if existing.deleting && !deleting {
                return Err(io::Error::other("deletion pending"));
            }
        }
        if let Some(a) = &advertisement {
            a.validate(id, &path)?;
        }
        let previous_host = s.definitions.get(id).and_then(|d|d.advertisement.as_ref())
            .zip(advertisement.as_ref())
            .filter(|(old,new)|old.host_socket != new.host_socket)
            .map(|(old,_)|old.host_socket.clone());
        let mut updated = s.definitions.clone();
        let a = advertisement.or_else(|| updated.get(id).and_then(|d| d.advertisement.clone()));
        updated.insert(
            id.into(),
            endpoints::Definition {
                advertisement: a,
                deleting,
            },
        );
        endpoints::save(&s.directory, &updated)?;
        s.definitions = updated;
        Ok((path, previous_host))
    })();
    let (socket_path, previous_host) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            if identity_refused{return Reply::Error{code:"collection_changed".into(),effects_uncertain:false};}
            crate::report_io("registration_failed", &error, serde_json::json!({
                "phase":"configuration", "target_id":id
            }).as_object().unwrap().clone());
            return Reply::Error { code:"endpoint_unavailable".into(), effects_uncertain:true };
        }
    };
    // The explicit declaration replaces old intent without deleting the endpoint,
    // listener or collection. Withdraw the previous live registration; an old
    // Host's availability must not veto configuration of the requested Host.
    if let Some(previous_host) = previous_host {
        let (owner, reference, still_used) = {
            let mut s = state.lock().expect("state");
            let reference = s.references.remove(id);
            let still_used = s.definitions.values().any(|d|
                d.advertisement.as_ref().is_some_and(|a|a.host_socket == previous_host));
            let owner = if still_used { s.presences.get(&previous_host).cloned() }
                else { s.presences.remove(&previous_host) };
            (owner, reference, still_used)
        };
        if let Some(owner) = owner {
            let mut owner = owner.lock().await;
            let cleanup = if !still_used { owner.release().await }
                else if let Some(reference) = reference { owner.unregister(reference).await }
                else { Ok(()) };
            if let Err(error) = cleanup {
                crate::report_io("registration_failed", &error, serde_json::json!({
                    "phase":"previous Host cleanup", "target_id":id, "host_socket":previous_host
                }).as_object().unwrap().clone());
            }
        }
    }
    match reconcile_one(state, id, true).await {
        Ok(()) => {
            if deleting {
                Reply::Deleted {
                    target_id: id.into(),
                }
            } else {
                Reply::Registered {
                    target_id: id.into(),
                    socket_path,
                    reference: state.lock().expect("state").references.get(id).expect("advertised registration").clone(),
                }
            }
        }
        Err(e) => {
            crate::report_io("registration_failed",&e,serde_json::json!({"phase":"reconciliation","target_id":id}).as_object().unwrap().clone());
            Reply::Error {
                code: "registration_unavailable".into(), effects_uncertain:true
            }
        }
    }
}
pub(crate) async fn maintenance(state: Shared, stop: tokio::sync::watch::Receiver<bool>) {
    reconcile_declarations(state, stop).await;
}
async fn reconcile_declarations(state: Shared, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut outages = std::collections::BTreeMap::new();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            _ = tick.tick() => {}
        }
        let reconcile = async {
            let coordination = state.lock().expect("state").coordination.clone();
            let _guard = coordination.lock().await;
            let groups = {
                let mut s = state.lock().expect("state");
                let mut groups = std::collections::BTreeMap::<String, Vec<String>>::new();
                for (id, definition) in &s.definitions {
                    groups.entry(definition.advertisement.as_ref().map(|a|a.host_socket.clone()).unwrap_or_default()).or_default().push(id.clone());
                }
                // Restore listeners independently of Host availability.
                for ids in groups.values_mut() {
                    ids.retain(|id| {
                        if !s.definitions[id].deleting && let Err(error)=restore(&mut s,id) {
                            crate::report_io("registration_failed",&error,serde_json::json!({"phase":"degraded","target_id":id}).as_object().unwrap().clone());
                            return false;
                        }
                        true
                    });
                }
                groups
            };
            // An unavailable Host must not hold up presence on another Host.
            let mut tasks = tokio::task::JoinSet::new();
            outages.retain(|host, _| groups.contains_key(host));
            for (host, ids) in groups {
                let state = state.clone();
                tasks.spawn(async move {
                    let owner=state.lock().expect("state").presences.get(&host).cloned();
                    if let Some(owner)=owner && let Err(error)=owner.lock().await.maintain().await {
                        return (host,Some(("presence",None,error)));
                    }
                    for id in ids {
                        if let Err(error)=reconcile_one(&state,&id,false).await {
                            return (host,Some(("degraded",Some(id),error)));
                        }
                    }
                    (host,None)
                });
            }
            while let Some(joined)=tasks.join_next().await {
                let (host,failure)=match joined {
                    Ok(result)=>result,
                    Err(error)=>{
                        crate::report_io("registration_failed",&io::Error::other(error),serde_json::json!({"phase":"maintenance"}).as_object().unwrap().clone());
                        continue;
                    }
                };
                if let Some((phase,target,error))=failure {
                    let signature=(phase,target.clone(),error.kind(),error.raw_os_error(),error.to_string());
                    if outages.get(&host)!=Some(&signature) {
                        crate::report_io("registration_failed",&error,serde_json::json!({"phase":phase,"host_socket":host,"target_id":target}).as_object().unwrap().clone());
                        outages.insert(host,signature);
                    }
                } else if outages.remove(&host).is_some() {
                    let context=mrc_reporting::Reporter::new("mrc-broker",env!("CARGO_PKG_VERSION")).context(None,None,Some("registration".into()));
                    let facts=serde_json::json!({"host_socket":host,"state":"recovered"}).as_object().unwrap().clone();
                    if let Ok(header)=context.header(protocol::report::Level::Warning,protocol::report::Disposition::Observation,"registration_recovered","Host registration is available again",facts) {
                        let _=context.emit(header);
                    }
                }
            }
        };
        tokio::select! {
            _ = stop.changed() => break,
            _ = reconcile => {}
        }
    }
}

/// End live advertisements, not durable endpoint intent. No client detach calls this.
pub(crate) async fn shutdown(state: &Shared) -> io::Result<()> {
    let owners = state.lock().expect("state").presences.values().cloned().collect::<Vec<_>>();
    let mut tasks = tokio::task::JoinSet::new();
    for owner in owners {
        tasks.spawn(async move {
            let result=owner.lock().await.release().await;
            if let Err(error)=&result {crate::report_io("registration_failed",&error,serde_json::json!({"phase":"presence cleanup failed"}).as_object().unwrap().clone());}
            result
        });
    }
    let mut failure=None;
    while let Some(result)=tasks.join_next().await {
        match result {Ok(Ok(()))=>{},Ok(Err(error))=>failure=Some(error),Err(error)=>failure=Some(io::Error::other(error))}
    }
    match failure{Some(error)=>Err(error),None=>Ok(())}
}

#[cfg(test)]
mod tests {
    use protocol::interfaces::host;
    use tokio::{io::{AsyncBufReadExt, AsyncWriteExt, BufReader}, net::UnixListener};
    #[tokio::test]
    async fn presence_stays_connected_while_endpoint_coordination_is_busy() {
        use tokio::io::AsyncReadExt;
        let directory=tempfile::tempdir().unwrap();let path=directory.path().join("host.sock");
        let listener=UnixListener::bind(&path).unwrap();
        let server=tokio::spawn(async move {
            let(stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);let mut bytes=Vec::new();
            reader.read_until(b'\n',&mut bytes).await.unwrap();
            let request:host::Request=protocol::codec::decode(&bytes,host::MAX_REQUEST).unwrap();
            assert!(matches!(request.command,host::Command::AcquirePresence{}));
            let response=host::Response{request_id:request.request_id,report_id:None,protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:request.trace_id,reply:host::Reply::Presence{presence_id:uuid::Uuid::new_v4().to_string().parse().unwrap()}};
            let mut bytes=protocol::codec::encode(&response,host::MAX_RESPONSE).unwrap();bytes.push(b'\n');reader.get_mut().write_all(&bytes).await.unwrap();
            // No renewal frames, and no EOF until owner drops.
            assert!(tokio::time::timeout(std::time::Duration::from_millis(100),reader.read(&mut [0])).await.is_err());
            assert_eq!(reader.read(&mut [0]).await.unwrap(),0);
        });
        let mut owner=output_registration::Presence::new(path);owner.maintain().await.unwrap();
        let coordination=tokio::sync::Mutex::new(());let _busy=coordination.lock().await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        drop(owner);server.await.unwrap();
    }
}
