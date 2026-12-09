//! MRC broker wire contracts and structural validation.

pub mod broker;
pub mod tool_broker;

use mrc_discovery_protocol::interfaces::{runtime_gate, ssh};
use mrc_discovery_protocol::{
    TraceId, deserialize_present, output, report, schemas, tools, validation,
};
use mrc_wire_host::host;
