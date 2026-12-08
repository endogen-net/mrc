//! Host's per-Session dispatch ordering. This core owns neither submission packages
//! nor Flow/Queue semantics. The service must durably admit a unit before making
//! it eligible here, and durably record release before dispatching its successor.
//!
//! This is not a public unit-control API. Unit-specific owners signal release;
//! process supervision supplies settlement. No-Session execution bypasses this core.
use protocol::TraceId;
use serde::{Serialize, Deserialize};
use std::collections::{BTreeMap, VecDeque};

pub mod storage;

/// Bounds retained scheduling entries, not processes. Host separately limits
/// simultaneously executing activities.
pub const MAX_UNITS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error { Duplicate, Capacity, NotFound, Busy, OutOfOrder, Releasing, Blocked }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Block { Restart, SettlementUnconfirmed }

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Active {
    id: TraceId,
    executions: Vec<TraceId>,
    releasing: bool,
    uncertain: bool,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lane {
    waiting: VecDeque<TraceId>,
    active: Option<Active>,
    blocked: Option<Block>,
}

/// Only explicitly Session-associated units belong here. Session IDs are opaque keys;
/// Host does not read Session definitions, State history, or application results.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    lanes: BTreeMap<String, Lane>,
}
impl Schedule {
    pub fn executions(&self, session: &str) -> &[TraceId] {
        self.lanes.get(session).and_then(|lane| lane.active.as_ref())
            .map(|active| active.executions.as_slice()).unwrap_or(&[])
    }
    pub fn waiting(&self, session: &str) -> Vec<TraceId> {
        self.lanes.get(session).map(|lane| lane.waiting.iter().copied().collect()).unwrap_or_default()
    }
    fn contains(&self, id: TraceId) -> bool {
        self.lanes.values().any(|lane| lane.waiting.contains(&id)
            || lane.active.as_ref().is_some_and(|active| active.id == id))
    }
    fn count(&self) -> usize {
        self.lanes.values().map(|lane| lane.waiting.len() + usize::from(lane.active.is_some())).sum()
    }
    /// Accept ordering only. This never dispatches or prepares a submission.
    pub fn enqueue(&mut self, session: String, id: TraceId) -> Result<(), Error> {
        if self.contains(id) { return Err(Error::Duplicate); }
        if self.count() >= MAX_UNITS || !self.lanes.contains_key(&session) && self.lanes.len() >= MAX_UNITS {
            return Err(Error::Capacity);
        }
        self.lanes.entry(session).or_default().waiting.push_back(id);
        Ok(())
    }
    /// One candidate per free Session. No cross-Session order is promised. The service
    /// decides how many candidates it can dispatch within its process capacity.
    pub fn ready(&self) -> Vec<(&str, TraceId)> {
        self.lanes.iter().filter_map(|(session, lane)| {
            if lane.active.is_some() || lane.blocked.is_some() { return None; }
            lane.waiting.front().map(|id| (session.as_str(), *id))
        }).collect()
    }
    pub fn active(&self, session: &str) -> Option<TraceId> {
        self.lanes.get(session)?.active.as_ref().map(|active| active.id)
    }
    pub fn blocked(&self, session: &str) -> Option<Block> {
        self.lanes.get(session).and_then(|lane| lane.blocked)
    }
    /// A type-specific owner may withdraw its undispatched work.
    pub fn withdraw(&mut self,session:&str,unit:TraceId)->Result<(),Error> {
        let lane=self.lanes.get_mut(session).ok_or(Error::NotFound)?;
        let index=lane.waiting.iter().position(|id|*id==unit).ok_or(Error::NotFound)?;
        lane.waiting.remove(index);self.remove_empty(session);Ok(())
    }
    /// Called only after the service has committed the dispatch transition.
    pub fn dispatch(&mut self, session: &str, id: TraceId) -> Result<(), Error> {
        let lane = self.lanes.get_mut(session).ok_or(Error::NotFound)?;
        if lane.blocked.is_some() { return Err(Error::Blocked); }
        if lane.active.is_some() { return Err(Error::Busy); }
        if lane.waiting.front() != Some(&id) { return Err(Error::OutOfOrder); }
        lane.waiting.pop_front();
        lane.active = Some(Active { id, executions: Vec::new(), releasing: false, uncertain: false });
        Ok(())
    }
    /// A parent's sequential child uses its existing ownership, not enqueue().
    /// The root process, if any, must also be registered as an execution.
    pub fn execution_started(&mut self, session: &str, unit: TraceId, execution: TraceId) -> Result<(), Error> {
        let lane = self.lanes.get_mut(session).ok_or(Error::NotFound)?;
        if lane.blocked.is_some() { return Err(Error::Blocked); }
        let active = lane.active.as_mut().filter(|active| active.id == unit).ok_or(Error::NotFound)?;
        if active.releasing { return Err(Error::Releasing); }
        // A sequential Session may have its owner process and one child alive
        // together, never two children. A Queue unit need not have an owner
        // process. Admission establishes which unit types may submit children.
        if active.executions.contains(&execution) { return Err(Error::Duplicate); }
        if execution != unit && active.executions.iter().any(|id| *id != unit) {
            return Err(Error::Busy);
        }
        active.executions.push(execution);
        Ok(())
    }
    /// Returns true only when ownership was released. Nonzero *confirmed* exits
    /// do not block scheduling; application success belongs to the unit owner.
    pub fn execution_settled(&mut self, session: &str, unit: TraceId, execution: TraceId) -> Result<bool, Error> {
        let lane = self.lanes.get_mut(session).ok_or(Error::NotFound)?;
        let active = lane.active.as_mut().filter(|active| active.id == unit).ok_or(Error::NotFound)?;
        let index = active.executions.iter().position(|id| *id == execution).ok_or(Error::NotFound)?;
        active.executions.remove(index);
        Ok(self.release_if_settled(session))
    }
    /// The type-specific owner has finished/stopped. The reason is deliberately
    /// absent: a success, pause, cancellation or failure uses the same lifecycle.
    pub fn release(&mut self, session: &str, unit: TraceId) -> Result<bool, Error> {
        let lane = self.lanes.get_mut(session).ok_or(Error::NotFound)?;
        let active = lane.active.as_mut().filter(|active| active.id == unit).ok_or(Error::NotFound)?;
        active.releasing = true;
        Ok(self.release_if_settled(session))
    }
    fn release_if_settled(&mut self, session: &str) -> bool {
        let lane = self.lanes.get_mut(session).expect("owned lane");
        if !lane.active.as_ref().is_some_and(|active| active.releasing && active.executions.is_empty() && !active.uncertain) {
            return false;
        }
        lane.active = None;
        self.remove_empty(session);
        true
    }
    fn remove_empty(&mut self, session: &str) {
        if self.lanes.get(session).is_some_and(|lane| lane.active.is_none() && lane.waiting.is_empty() && lane.blocked.is_none()) {
            self.lanes.remove(session);
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(n: u128) -> TraceId { format!("{n:08x}-0000-4000-8000-000000000000").parse().unwrap() }
    fn running() -> Schedule {
        let mut schedule = Schedule::default();
        schedule.enqueue("session".into(), id(1)).unwrap();
        schedule.dispatch("session", id(1)).unwrap();
        schedule
    }
    #[test]
    fn fifo_waits_for_owner_release_not_a_gap_between_children() {
        let mut schedule = running();
        schedule.enqueue("session".into(), id(2)).unwrap();
        schedule.execution_started("session", id(1), id(10)).unwrap();
        assert!(!schedule.execution_settled("session", id(1), id(10)).unwrap());
        assert!(schedule.ready().is_empty());
        schedule.execution_started("session", id(1), id(11)).unwrap();
        assert!(!schedule.release("session", id(1)).unwrap());
        assert!(schedule.ready().is_empty());
        assert!(schedule.execution_settled("session", id(1), id(11)).unwrap());
        assert_eq!(schedule.ready(), vec![("session", id(2))]);
    }
    #[test]
    fn settlement_then_release_and_release_then_settlement_are_equivalent() {
        for release_first in [false, true] {
            let mut schedule = running();
            schedule.execution_started("session", id(1), id(10)).unwrap();
            if release_first {
                assert!(!schedule.release("session", id(1)).unwrap());
                assert!(schedule.execution_settled("session", id(1), id(10)).unwrap());
            } else {
                assert!(!schedule.execution_settled("session", id(1), id(10)).unwrap());
                assert!(schedule.release("session", id(1)).unwrap());
            }
            assert_eq!(schedule.active("session"), None);
            assert!(schedule.lanes.is_empty());
        }
    }
    #[test]
    fn independent_sessions_can_dispatch_but_one_session_cannot_skip_its_head() {
        let mut schedule = running();
        schedule.enqueue("session".into(), id(2)).unwrap();
        schedule.enqueue("other".into(), id(3)).unwrap();
        assert_eq!(schedule.ready(), vec![("other", id(3))]);
        assert_eq!(schedule.dispatch("session", id(2)), Err(Error::Busy));
        schedule.dispatch("other", id(3)).unwrap();
        schedule.release("session", id(1)).unwrap();
        schedule.enqueue("session".into(), id(4)).unwrap();
        assert_eq!(schedule.dispatch("session", id(4)), Err(Error::OutOfOrder));
        schedule.dispatch("session", id(2)).unwrap();
    }
    #[test]
    fn child_requires_current_owner_and_cannot_start_after_release() {
        let mut schedule = running();
        assert_eq!(schedule.execution_started("session", id(2), id(10)), Err(Error::NotFound));
        schedule.execution_started("session", id(1), id(10)).unwrap();
        assert_eq!(schedule.execution_started("session", id(1), id(10)), Err(Error::Duplicate));
        assert_eq!(schedule.execution_started("session", id(1), id(11)), Err(Error::Busy));
        assert!(!schedule.release("session", id(1)).unwrap());
        assert_eq!(schedule.execution_started("session", id(1), id(11)), Err(Error::Releasing));
        assert_eq!(schedule.execution_settled("session", id(2), id(10)), Err(Error::NotFound));
        assert_eq!(schedule.execution_settled("session", id(1), id(12)), Err(Error::NotFound));
        assert!(schedule.execution_settled("session", id(1), id(10)).unwrap());
    }
    #[test]
    fn coordinator_exit_does_not_release_a_still_running_child() {
        let mut schedule = running();
        schedule.execution_started("session", id(1), id(1)).unwrap();
        schedule.execution_started("session", id(1), id(10)).unwrap();
        schedule.enqueue("session".into(), id(2)).unwrap();
        schedule.execution_settled("session", id(1), id(1)).unwrap();
        assert!(!schedule.release("session", id(1)).unwrap());
        assert!(schedule.ready().is_empty());
        assert!(schedule.execution_settled("session", id(1), id(10)).unwrap());
        assert_eq!(schedule.ready(), vec![("session", id(2))]);
    }
    #[test]
    fn duplicate_unit_ids_and_capacity_reject_without_changing_order() {
        let mut schedule = running();
        assert_eq!(schedule.enqueue("other".into(), id(1)), Err(Error::Duplicate));
        for n in 2..=MAX_UNITS { schedule.enqueue("session".into(), id(n as u128)).unwrap(); }
        assert_eq!(schedule.enqueue("other".into(), id(2000)), Err(Error::Capacity));
        assert_eq!(schedule.count(), MAX_UNITS);
        schedule.release("session", id(1)).unwrap();
        assert_eq!(schedule.ready(), vec![("session", id(2))]);
    }

}
