//! Read-only projection of Broker-owned facts. Never reconcile or probe Host here.
use crate::{State, endpoints};
use protocol::interfaces::broker::{AdvertisementInfo, EndpointInfo, ExportInfo, Reply};
use std::path::Path;

pub fn inspect(state: &mut State, id: &str) -> Reply {
    let Some(definition) = state.definitions.get(id) else {
        return Reply::Error {
            code: "not_found".into(), effects_uncertain:false
        };
    };
    let target = state.targets.get(id);
    let endpoint = EndpointInfo {
        target_id: id.into(),
        socket_path: endpoints::path(&state.directory, id),
        deleting: definition.deleting,
        collection: target.and_then(|t|t.collection.info()),
        ingress_ready: target.is_some_and(|t| {
            !t.listener.is_finished()
                && endpoints::identity(Path::new(&t.path)).ok() == Some(t.identity)
        }),
        attach_available: !definition.deleting && target.is_some(),
        advertisement: definition
            .advertisement
            .as_ref()
            .map(|a| AdvertisementInfo {
                host_socket: a.host_socket.clone(),
                select: a.select.clone(),
                scope: a.scope.clone(),
            }),
        exports: state
            .exports
            .iter_mut()
            .filter(|(_, e)| e.target_id == id)
            .map(|(id, e)| ExportInfo {
                export_id: id.clone(),
                remote_socket: e
                    .config
                    .remote_socket
                    .to_str()
                    .expect("validated socket")
                    .into(),
                forward_process_alive: e.forward.as_mut().is_some_and(|f| f.alive()),
            })
            .collect(),
    };
    Reply::Endpoint { endpoint }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    fn endpoint(reply: Reply) -> EndpointInfo {
        let Reply::Endpoint { endpoint } = reply else {
            panic!("expected endpoint");
        };
        endpoint
    }
    #[tokio::test]
    async fn inspection_does_not_restore_or_commission_and_reports_local_degradation() {
        let directory = tempfile::tempdir().unwrap();
        let mut state = State {
            presences: BTreeMap::new(),
            references: BTreeMap::new(),
            definitions: BTreeMap::new(),
            coordination: Arc::new(tokio::sync::Mutex::new(())),
            exports: BTreeMap::new(),
            directory: directory.path().into(),
            targets: BTreeMap::new(),
            workers: JoinSet::new(),
            retiring_exports: JoinSet::new(),
            budget: Arc::new(Semaphore::new(MEMORY)),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        };
        assert!(
            matches!(inspect(&mut state,"missing"), Reply::Error { code, .. } if code == "not_found")
        );
        assert!(state.definitions.is_empty());
        let path = open(&mut state, "shared").unwrap();
        let ready = endpoint(inspect(&mut state, "shared"));
        assert!(ready.ingress_ready && ready.attach_available && ready.advertisement.is_none());
        std::fs::remove_file(&path).unwrap();
        let degraded = endpoint(inspect(&mut state, "shared"));
        assert!(!degraded.ingress_ready && degraded.attach_available);
        assert!(
            !Path::new(&path).exists(),
            "inspection must not restore a listener"
        );
        state.definitions.get_mut("shared").unwrap().deleting = true;
        assert!(!endpoint(inspect(&mut state, "shared")).attach_available);
        state.workers.abort_all();
        while state.workers.join_next().await.is_some() {}
    }
}
