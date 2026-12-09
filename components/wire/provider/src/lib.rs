//! MRC provider wire contracts and structural validation.

pub mod auth;
pub mod control;
pub mod turn;

#[cfg(test)]
use mrc_discovery_protocol::codec;
use mrc_discovery_protocol::interfaces::invocation;
use mrc_discovery_protocol::{TraceId, component, deserialize_present, schemas, validation};
