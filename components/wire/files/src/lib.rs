//! MRC files wire contracts and structural validation.

pub mod tool_code;
pub mod tool_files;
pub mod tool_git;

use mrc_discovery_protocol::interfaces::invocation;
use mrc_discovery_protocol::{
    TraceId, component, deserialize_present, message, output, schemas, tools, validation,
};
