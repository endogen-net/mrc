//! MRC execute wire contracts and structural validation.

pub mod execute;

use mrc_discovery_protocol::interfaces::{invocation, runtime_gate};
use mrc_discovery_protocol::{
    TraceId, codec, component, correlation, interfaces, observation, output, report, schemas,
    tools, validation,
};
