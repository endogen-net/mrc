//! MRC knowledge wire contracts and structural validation.

pub mod policy;
pub mod tool_understanding;
pub mod understanding;

use mrc_discovery_protocol::interfaces::runtime_gate;
use mrc_discovery_protocol::{TraceId, correlation, output, schemas, tools, validation};
