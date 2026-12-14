//! One run coordinator. Provider, tool implementation and storage remain external owners.
pub mod composition;
mod credentials;
pub mod clock;
pub mod connectivity;
pub mod contract;
pub mod core;
pub mod core_contract;
pub mod execute_endpoint;
pub mod observation;
pub mod protocol;
pub mod transport;
pub mod text;
pub mod turn_endpoint;

pub mod output;

pub mod dependency_records;

pub mod records;

pub mod recording;

pub mod control;

pub mod publication;

pub mod scratch;
mod stats;
mod continuations;
mod reasoning;
mod working_context;

mod retention;
