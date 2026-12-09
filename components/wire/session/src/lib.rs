//! MRC session wire contracts and structural validation.

pub mod cli;
pub mod consolidate;
pub mod goal;
pub mod run;
pub mod setup;
pub mod state;
pub mod submit;

use mrc_discovery_protocol::interfaces::{invocation, mailbox, runtime_gate, ssh};
use mrc_discovery_protocol::{
    TraceId, component, correlation, deserialize_present, interfaces, location, message,
    output, report, schemas, tools, validation,
};
use mrc_wire_artifact::artifact;
use mrc_wire_context::context;
use mrc_wire_host::queue;
use mrc_wire_knowledge::understanding;
use mrc_wire_provider::{auth, turn};
use mrc_wire_scratch::scratch;
