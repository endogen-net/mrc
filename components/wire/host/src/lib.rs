//! MRC host wire contracts and structural validation.

pub mod host;
pub mod queue;
mod queue_commands;
pub mod queue_handoff;

use mrc_discovery_protocol::interfaces::{invocation, mailbox, runtime_gate};
use mrc_discovery_protocol::{
    TraceId, commands, component, deserialize_present, message, output, report, schemas, validation,
};
