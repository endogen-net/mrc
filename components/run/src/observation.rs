//! Run-owned coordination observations; never model text, replay, or dependency telemetry.
use crate::core::{ErrorDetails, Outcome};
use serde::Serialize;
#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event<'a> {
    WorkspaceStarted { turn: usize },
    ToolsDiscovering { turn: usize },
    Paused {turn:usize,next_tool:Option<usize>},
    Resumed {turn:usize},
    ModelStarted {
        turn: usize,
    },
    ToolBatch {
        turn: usize,
        tool_calls: usize,
    },
    ToolStarted {
        turn: usize,
        tool_index: usize,
    },
    ToolCompleted {
        turn: usize,
        tool_index: usize,
    },
    Outcome {
        status: &'static str,
        turns: usize,
        tool_calls_completed: usize,
        error: Option<&'static str>,
        effects_uncertain: bool,
        error_details: &'a Option<ErrorDetails>,
    },
    Failure {
        code: &'static str,
        effects_uncertain: bool,
    },
}
pub trait Observer {
    fn emit(&mut self, event: Event<'_>);
}
pub struct Ignore;
impl Observer for Ignore {
    fn emit(&mut self, _: Event<'_>) {}
}

impl<'a> Event<'a> {
    pub fn outcome(out: &'a Outcome) -> Self {
        Self::Outcome {
            status: out.status,
            turns: out.turns,
            tool_calls_completed: out.tool_calls_completed,
            error: out.error,
            effects_uncertain: out.effects_uncertain,
            error_details: &out.error_details,
        }
    }
}
