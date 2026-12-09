//! MRC context wire contracts and structural validation.

pub mod context;
use mrc_wire_knowledge::policy;

use mrc_discovery_protocol::interfaces::invocation;
use mrc_discovery_protocol::{
    TraceId, component, correlation, location, output, schemas, validation,
};
