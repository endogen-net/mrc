//! MRC automation wire contracts and structural validation.

pub mod cron;

#[cfg(test)]
use mrc_discovery_protocol::codec;
use mrc_discovery_protocol::interfaces::{invocation, runtime_gate};
use mrc_discovery_protocol::{TraceId, message, output, report, validation};
use mrc_wire_routing::tool_runtime;
use mrc_wire_session::state;
