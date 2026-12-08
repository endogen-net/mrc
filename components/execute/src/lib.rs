//! Tool execution owner. No provider communication, conversation or next-turn policy.
#[cfg(not(target_os = "linux"))]
compile_error!("mrc-execute basic local transport supports Linux only");
mod reply;
pub mod contract;
pub mod definitions;
pub mod host;
pub mod observation;
pub mod output;
pub mod records;
mod subprocess;
pub mod capture;
pub use host::Host;

pub mod publication;
pub mod gate_adapter;

mod tool_events;
