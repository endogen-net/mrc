//! MRC entry wire contracts and structural validation.

pub mod handoff;
pub mod wizard;
pub mod wizard_live;

use mrc_discovery_protocol::interfaces::{invocation, mailbox, runtime_gate};
use mrc_discovery_protocol::{TraceId, schemas, validation};
use mrc_wire_session::{setup, state, submit};
