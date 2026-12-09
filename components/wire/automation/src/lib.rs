//! MRC automation wire contracts and structural validation.

pub mod cron;
pub mod flow;

#[cfg(test)]
use mrc_discovery_protocol::codec;
use mrc_discovery_protocol::interfaces::{invocation, runtime_gate};
use mrc_discovery_protocol::{TraceId, message, output, report, schemas, tools, validation};
use mrc_wire_host::host;
use mrc_wire_routing::tool_runtime;
use mrc_wire_session::state;
