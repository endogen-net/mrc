//! MRC error wire contracts and structural validation.

pub mod tool_error;

use mrc_discovery_protocol::interfaces::runtime_gate;
use mrc_discovery_protocol::{TraceId, error_store, output, schemas, tools, validation};
