//! Live receiver ownership. No desired declarations or presences survive Host restart.
use protocol::TraceId;
use mrc_wire_host::host::*;
use std::collections::{BTreeMap, BTreeSet};

const PRESENCE_LIMIT: usize = 256;
struct Owned {
    registration: Registration,
    reference: RegistrationRef,
}
#[derive(Default)]
pub(crate) struct Registrations {
    presences: BTreeSet<String>,
    entries: BTreeMap<String, Owned>,
}
fn id() -> TraceId {
    uuid::Uuid::new_v4().to_string().parse().expect("UUID")
}
fn error(code: &str) -> Reply {
    Reply::Error {
        code: code.parse().expect("Wire code"),
        uncertain: false,
    }
}
fn presence_reply(presence_id: TraceId) -> Reply {
    Reply::Presence { presence_id }
}
impl Registrations {
    pub fn acquire(&mut self) -> Reply {
        if self.presences.len() >= PRESENCE_LIMIT {
            return error("response_limit");
        }
        let presence_id = id();
        self.presences.insert(presence_id.to_string());
        presence_reply(presence_id)
    }
    pub fn release(&mut self, presence_id: TraceId) -> Reply {
        self.presences.remove(&presence_id.to_string());
        self.entries
            .retain(|_, owned| owned.reference.presence_id != presence_id);
        Reply::PresenceReleased {}
    }
    pub fn register(&mut self, presence_id: TraceId, registration: Registration) -> Reply {
        if !self.presences.contains(&presence_id.to_string()) {
            return error("presence_lost");
        }
        let path = registration.target.socket_path.clone();
        if let Some(old) = self.entries.get(&path) {
            // A live owner cannot be displaced by a different owner's late request.
            if old.reference.presence_id != presence_id {
                return error("conflict");
            }
            if old.registration == registration {
                return Reply::Registered {
                    reference: old.reference.clone(),
                };
            }
        } else if self.entries.len() >= protocol::output::MAX_TARGETS {
            return error("response_limit");
        }
        let reference = RegistrationRef {
            socket_path: path.clone(),
            presence_id,
            registration_id: id(),
        };
        self.entries.insert(
            path,
            Owned {
                registration,
                reference: reference.clone(),
            },
        );
        Reply::Registered { reference }
    }
    pub fn unregister(&mut self, reference: RegistrationRef) -> Reply {
        if self
            .entries
            .get(&reference.socket_path)
            .is_some_and(|owned| owned.reference != reference)
        {
            return error("registration_missing");
        }
        self.entries.remove(&reference.socket_path);
        Reply::Unregistered {}
    }
    pub fn list(&self) -> Vec<Registration> {
        self.entries
            .values()
            .map(|owned| owned.registration.clone())
            .collect()
    }
    pub fn targets(&self, trace: TraceId, session: Option<&str>) -> Vec<protocol::output::Target> {
        self.entries
            .values()
            .filter(|owned| owned.registration.matches(trace, session))
            .map(|owned| owned.registration.target.clone())
            .collect()
    }
    pub fn satisfies(
        &self,
        references: &[RegistrationRef],
        trace: TraceId,
        session: Option<&str>,
    ) -> bool {
        references.iter().all(|reference| {
            self.entries
                .get(&reference.socket_path)
                .is_some_and(|owned| {
                    owned.reference == *reference && owned.registration.matches(trace, session)
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn registration(path: &str) -> Registration {
        Registration {
            target: protocol::output::Target {
                producer_sockets:Default::default(), id: "test".into(),
                socket_path: path.into(),
                select: protocol::output::Selection {
                    kinds: vec![protocol::output::Kind::Data],
                    ..Default::default()
                },
            },
            scope: Scope::All,
        }
    }
    fn acquire(registry: &mut Registrations) -> TraceId {
        match registry.acquire() {
            Reply::Presence { presence_id, .. } => presence_id,
            _ => panic!("acquire"),
        }
    }
    fn register(registry: &mut Registrations, owner: TraceId, path: &str) -> RegistrationRef {
        match registry.register(owner, registration(path)) {
            Reply::Registered { reference } => reference,
            _ => panic!("register"),
        }
    }
    #[test]
    fn every_admitted_registration_fits_the_component_envelope() {
        let mut registry = Registrations::default();
        let owner = acquire(&mut registry);
        for i in 0..protocol::output::MAX_TARGETS {
            register(&mut registry, owner, &format!("/tmp/output-{i}.sock"));
            if i == 23 {
                let targets = registry.targets(id(), None);
                assert_eq!(targets.len(), 24);
                protocol::output::validate_targets(&targets).unwrap();
            }
        }
        let targets = registry.targets(id(), None);
        protocol::output::validate_targets(&targets).unwrap();
        assert_eq!(targets.len(), protocol::output::MAX_TARGETS);
        assert!(matches!(registry.register(owner, registration("/tmp/extra.sock")), Reply::Error{..}));
        assert_eq!(registry.targets(id(), None), targets);
    }
    #[test]
    fn one_presence_covers_many_specs_and_release_does_not_touch_another_owner() {
        let mut registry = Registrations::default();
        let owner = acquire(&mut registry);
        let other = acquire(&mut registry);
        let a = register(&mut registry, owner, "/tmp/a.sock");
        let b = register(&mut registry, owner, "/tmp/b.sock");
        let c = register(&mut registry, other, "/tmp/c.sock");
        registry.unregister(a);
        assert!(registry.satisfies(&[b.clone(), c.clone()], id(), None));
        registry.release(owner);
        assert!(!registry.satisfies(&[b], id(), None));
        assert!(registry.satisfies(&[c], id(), None));
    }
    #[test]
    fn disconnect_withdraws_every_spec_and_old_operations_cannot_affect_returning_owner() {
        let mut registry = Registrations::default();
        let old = acquire(&mut registry);
        let a = register(&mut registry, old, "/tmp/a.sock");
        register(&mut registry, old, "/tmp/b.sock");
        registry.release(old);
        assert!(registry.list().is_empty());
        let new = acquire(&mut registry);
        let replacement = register(&mut registry, new, "/tmp/a.sock");
        registry.release(old);
        registry.unregister(a);
        assert!(matches!(
            registry.register(old, registration("/tmp/a.sock")),
            Reply::Error { .. }
        ));
        assert!(registry.satisfies(&[replacement], id(), None));
    }
    #[test]
    fn references_fence_selection_replacement_and_require_scope_match() {
        let mut registry = Registrations::default();
        let owner = acquire(&mut registry);
        let old = register(&mut registry, owner, "/tmp/a.sock");
        assert_eq!(old, register(&mut registry, owner, "/tmp/a.sock"));
        let mut changed = registration("/tmp/a.sock");
        changed.scope = Scope::Session {
            session_id: "a".into(),
        };
        let Reply::Registered { reference: new } = registry.register(owner, changed) else {
            panic!("replace")
        };
        assert!(!registry.satisfies(&[old], id(), Some("a")));
        assert!(!registry.satisfies(std::slice::from_ref(&new), id(), Some("b")));
        assert!(registry.satisfies(&[new], id(), Some("a")));
    }
}
