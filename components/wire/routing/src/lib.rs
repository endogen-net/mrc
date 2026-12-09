//! MRC routing wire contracts and structural validation.

pub mod submit_queue;
pub mod tool_queue;
pub mod tool_runtime;

use mrc_discovery_protocol::interfaces::{invocation, runtime_gate};
use mrc_discovery_protocol::{TraceId, component, output, schemas, tools, validation};
use mrc_wire_broker::broker;
use mrc_wire_host::{host, queue};
use mrc_wire_session::{goal, state, submit};
