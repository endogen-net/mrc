//! MRC artifact wire contracts and structural validation.

pub mod artifact;
pub mod tool_artifact;

use mrc_discovery_protocol::interfaces::{runtime_gate, ssh};
use mrc_discovery_protocol::{
    TraceId, correlation, error_code, output, schemas, tools, validation,
};
