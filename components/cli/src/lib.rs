//! Transcript client. Submit owns preparation; Run owns execution and continuation.
pub mod failure;
pub mod framing;
pub mod process;
pub mod goals;
pub mod client;
pub mod connection;
pub mod runtime;
pub mod input;

pub mod stats;

pub mod text;
mod presentation;

pub mod reasoning;

pub mod terminal;
mod completion;

pub mod config;
pub mod aliases;
pub mod foreground;
pub mod navigation;
pub mod commands;
pub mod ui_commands;

pub mod output_format;

pub mod history;

pub mod attachment;

mod component;
pub mod component_commands;
pub mod command_frontend;
pub mod last;
pub mod inspect;
pub mod scratch;
pub mod goal_commands;
pub mod state_commands;
#[cfg(test)]
#[path = "../../../tests/components/cli/common/mod.rs"]
mod test_discovery;
pub mod live;
pub mod live_discovery;
pub mod picker;
pub mod operator_terminal;

pub mod progress;




pub mod wizard;

pub mod queue;

pub mod capabilities;

pub mod friendly;
