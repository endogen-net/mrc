//! Public executable interfaces. Only exchanged shapes and structural checks.
pub mod auth;
pub mod turn;
pub mod execute;
pub mod runtime_gate;
pub mod ssh;
pub mod state;
pub mod policy;
pub mod understanding;
pub mod run;
pub mod artifact;
pub mod tool_understanding;
pub mod tool_queue;
pub mod tool_host;
pub mod context;
pub mod tool_exec;

pub mod host;
pub mod mailbox;
pub mod tool_files;

pub mod setup;

pub mod goal;

pub mod queue;
mod queue_commands;
pub mod queue_handoff;

pub mod invocation;
pub mod installation;
pub mod submit;
pub mod consolidate;

pub mod broker;

pub mod tool_broker;

pub mod tool_goal;

pub mod tool_setup;

pub mod tool_git;

pub mod tool_code;

pub mod tool_artifact;

pub mod tool_runtime;

pub mod handoff;
pub mod wizard;

pub mod cron;

pub mod flow;

pub mod tool_state;

pub mod tool_error;

pub mod submit_queue;

pub mod cli;

pub mod wizard_live;
pub mod tool_inform;
pub mod scratch;
