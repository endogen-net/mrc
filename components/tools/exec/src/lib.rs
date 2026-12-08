//! Shell execution shared by the ordinary tool entry and standalone maintenance composers.
#[cfg(not(target_os = "linux"))]
compile_error!("mrc-tool-exec supports Linux only");
pub mod records;
pub mod outcome;
mod capture;
pub mod live_output;
pub mod contract;
pub mod observation;
pub mod operation;
pub mod shell_events;
pub mod output;
mod process;

pub mod publication;
