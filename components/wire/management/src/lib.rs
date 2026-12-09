//! MRC management wire contracts and structural validation.

pub mod tool_goal;
pub mod tool_host;
pub mod tool_setup;
pub mod tool_state;

use mrc_discovery_protocol::interfaces::{invocation, mailbox, runtime_gate};
use mrc_discovery_protocol::{TraceId, output, schemas, tools, validation};
use mrc_wire_host::{host, queue};
use mrc_wire_provider::turn;
use mrc_wire_session::{goal, run, setup, state};
