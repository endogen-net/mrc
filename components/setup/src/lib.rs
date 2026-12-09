//! Setup owns guarded profile publication and resolution.
pub mod setup;
pub mod runtime;
mod state;
pub use state::Failure;
pub mod process;
mod framing;

pub mod defaults;
pub mod ordinary;

pub mod profiles;

pub mod publication;

pub mod tool_profiles;
pub mod migration;

pub mod resources;

pub mod operator_terminal;
