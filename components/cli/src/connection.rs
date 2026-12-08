//! Client availability, not execution lifecycle or recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Host,
    Broker,
}

#[derive(Default)]
pub struct Connections {
    host_lost: bool,
    broker_lost: bool,
}

impl Connections {
    pub fn lost(&self, service: Service) -> bool {
        match service {
            Service::Host => self.host_lost,
            Service::Broker => self.broker_lost,
        }
    }

    /// Return true only on a transition, so presentation does not repeat notices.
    pub fn set_lost(&mut self, service: Service, lost: bool) -> bool {
        let slot = match service {
            Service::Host => &mut self.host_lost,
            Service::Broker => &mut self.broker_lost,
        };
        let changed = *slot != lost;
        *slot = lost;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_connections_report_only_transitions() {
        let mut state = Connections::default();
        assert!(state.set_lost(Service::Host, true));
        assert!(!state.set_lost(Service::Host, true));
        assert!(!state.lost(Service::Broker));
        assert!(state.set_lost(Service::Broker, true));
        assert!(state.set_lost(Service::Host, false));
        assert!(state.lost(Service::Broker));
        assert!(!state.set_lost(Service::Host, false));
        assert!(state.set_lost(Service::Broker, false));
    }
}
