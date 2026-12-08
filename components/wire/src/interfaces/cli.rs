//! CLI-owned observations. These are retained UI measurements, never live State totals.
use crate::{TraceId, validation::{Invalid, Validate}};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const MAX_REQUEST: usize = 65536;
pub const MAX_RESPONSE: usize = 256 * 1024;
pub const LIVE_INTERFACE: &str = "cli-session";
pub const LIVE_VERSION:u32=4;

#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config { pub database_path: String }
impl Validate for Config {
    fn validate(&self) -> Result<(), Invalid> { super::invocation::absolute(&self.database_path) }
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="operation", rename_all="snake_case", deny_unknown_fields)]
pub enum Command {
    /// Read CLI-observed shell statistics for an explicit Goal, within the retention window.
    #[schemars(extend("x-mrc-text" = serde_json::json!({"positionals":["goal_id"]})))]
    ExecHistory { goal_id: String },
}
impl Validate for Command {
    fn validate(&self) -> Result<(), Invalid> { match self { Self::ExecHistory {goal_id} => super::state::identifier(goal_id) } }
}
#[derive(Clone, Copy, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Measurement { Context, History, Consolidation, Run, Turn }
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum ScratchScope { Run, Goal, Both }
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="type", rename_all="snake_case", deny_unknown_fields)]
pub enum LiveCommand {
    /// Read the latest measurement observed by this exact UI. Missing fields remain missing.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["view"]})))]
    Measurement { view: Measurement },
    /// Read observed shell use for this UI's selected execution; not an execution success claim.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    ExecSnapshot {},
    /// Inspect this UI's override for future submissions; this is not the active Run setting.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    FutureSettings {},
    /// Select reasoning for future submissions from this UI. Does not mutate a Goal or active Run.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["effort"]})))]
    FutureReasoningSet { effort: super::turn::Effort },
    /// Remove this UI's reasoning override; subsequent preparation uses the selected Goal/profile.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    FutureReasoningReset {},
    /// Request UI detach. Admitted work continues; the reply does not assert process exit.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    Detach {},
    /// Open this exact UI's picker over explicit candidates. Does not select or attach a Goal.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    PickerOpen { candidates: Vec<PickerCandidate> },
    /// Observe the retained state of this exact picker interaction.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["picker_id"]})))]
    PickerStatus { picker_id: TraceId },
    /// Request dismissal. Selection may already have completed; inspect the returned state.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["picker_id"]})))]
    PickerDismiss { picker_id: TraceId },
    /// Inspect this UI's current and previous Goal selection. Does not query or mutate Goal storage.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    GoalSelection {},
    /// Resolve and attach this UI to an explicit Goal; existing admitted work continues.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    GoalSelect { goal:super::goal::Selector },
    /// Return to this UI's previous Goal selection, if one exists.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    GoalPrevious {},
    /// List active Goals, open this UI's picker, then attach its selected Goal. Dismissal leaves selection unchanged.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    GoalChoose {},
    /// Compose an unprepared ordinary submission from this UI's settings and enqueue it in an explicit collection. Acceptance is not execution.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    QueueAppend {goal_id:String,queue_id:String,prompt:String},
    /// Submit consolidation for the explicitly expected selected Goal. Acceptance is not completion.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["goal_id"]})))]
    Consolidate { goal_id:String },
    /// Read the latest answer only for the expected selected Goal, retaining absence and in-progress facts.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["goal_id"]})))]
    LastAnswer { goal_id:String },
    /// Inspect live dispatch position and recorded calls for the selected Goal.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    Inspect {goal_id:String,query:String},
    /// Read current Scratch for the selected Goal. Use the returned Goal cursor for later pages.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    Scratch { goal_id:String, scope:ScratchScope, #[serde(default,skip_serializing_if="Option::is_none")] before:Option<i64> },
    /// List, show or explicitly run a named command belonging to the selected Goal.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    GoalCommand {
        goal_id:String, action:String, #[serde(default)] name:Option<String>,
        #[serde(default,skip_serializing_if="Option::is_none")] key:Option<String>,
    },
    /// Hand the terminal to a Goal's Wizard, or the independent global Wizard when goal is omitted/null. No Goal switch.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    WizardOpen { goal:Option<super::goal::Selector> },
    /// Visit a registered launcher and reopen this attachment after it exits.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["name"]})))]
    Spawn { name:String },
    /// Replace this client with a registered environment launcher. Omit name to choose.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    EnvironmentSwitch { name:Option<String> },
    /// Submit a new prompt for the selected Goal when idle.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["text"]})))]
    SubmitPrompt { text:String },
    /// Recall the preceding prompt.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    HistoryPrevious {  },
    /// Recall the following prompt.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    HistoryNext {  },
    /// Enter command mode.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    CommandMode {  },
    /// Enter insert mode.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    InsertMode {  },
    /// Open the reasoning selector.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    ReasoningMode {  },
    /// Show or select this client's investigation target for new submissions.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["name"]})))]
    Target {#[serde(default)] name:String},
    /// Edit the current input buffer.
    #[schemars(extend("x-mrc-outcome" = "owner_reply", "x-mrc-text" = serde_json::json!({"positionals":["action"]})))]
    Edit {action: EditAction},

}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum EditAction { Left, Right, Home, End, Backspace, Delete, Clear, Reset, Complete }
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalSelection {pub goal_id:String,pub session_id:Option<String>,pub previous_goal_id:Option<String>}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmissionAccepted {pub invocation_id:TraceId}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalChosen {pub selected:bool,pub selection:GoalSelection}
#[derive(Debug,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="state",rename_all="snake_case",deny_unknown_fields)]
pub enum LastAnswer {
    NoState {}, Empty {}, InProgress {}, Unavailable {},
    Failed { outcome:String }, Answer { text:String, output_format:Option<super::turn::OutputFormat> },
}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HandoffRequested {pub handoff_requested:bool}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PickerCandidate { pub id:String, pub label:String }
pub fn validate_candidates(candidates:&[PickerCandidate])->Result<(),Invalid>{
    if candidates.is_empty() || candidates.len()>1000 {return Err(Invalid("picker requires 1 to 1000 candidates"));}
    let mut ids=std::collections::BTreeSet::new();
    for candidate in candidates {
        super::state::identifier(&candidate.id)?;
        if candidate.id.chars().any(char::is_control) || !ids.insert(&candidate.id)
            || candidate.label.is_empty() || candidate.label.len()>4096 {return Err(Invalid("invalid picker candidate"));}
    }
    Ok(())
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="state",rename_all="snake_case",deny_unknown_fields)]
pub enum PickerState {
    Pending { dismissal_requested:bool },
    Selected { id:String },
    Dismissed {},
    Failed { code:crate::message::ErrorCode },
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PickerSnapshot {pub picker_id:TraceId,pub outcome:PickerState}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FutureSettings { pub reasoning_effort_override: Option<super::turn::Effort> }
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DetachRequested { pub detach_requested: bool }
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalCommand {
    pub target: String,
    pub cwd: String,
    pub argv: Vec<String>,
}
impl Validate for TerminalCommand {
    fn validate(&self) -> Result<(),Invalid> {
        if self.target.is_empty() || self.target.len()>64 || !self.target.bytes().all(|b|b.is_ascii_alphanumeric() || matches!(b,b'-'|b'_')) {
            return Err(Invalid("invalid terminal target"));
        }
        if !std::path::Path::new(&self.cwd).is_absolute() || self.cwd.len()>4096 || self.cwd.chars().any(char::is_control)
            || self.argv.is_empty() || self.argv.len()>128 || self.argv[0].is_empty()
            || self.argv.iter().any(|a|a.len()>4096 || a.chars().any(char::is_control))
            || self.argv.iter().map(String::len).sum::<usize>()>16384 {
            return Err(Invalid("expected absolute cwd and bounded argv"));
        }
        Ok(())
    }
}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalEndpoint {
    pub socket_path: std::path::PathBuf,
    pub instance_id: TraceId,
    pub mailbox_id: super::mailbox::Reference,
}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalAttachment {
    pub local: TerminalEndpoint,
    pub remote: Option<(super::ssh::Connection,TerminalEndpoint)>,
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="status",rename_all="snake_case",deny_unknown_fields)]
pub enum TerminalResult {
    Exited {exit_code:i32}, Signaled {signal:i32}, Declined, Expired, Busy,
    NoAttachedCli, RouteUnavailable, UnknownTarget, LaunchFailed, OutcomeUnknown,
}
/// Private attachment interface. General CLI live commands retain their own contract.
pub const TERMINAL_INTERFACE:&str="cli-terminal";
pub const TERMINAL_VERSION:u32=1;
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum TerminalOperation {
    /// Offer an argv command to the operator at this attachment.
    #[schemars(extend("x-mrc-outcome" = "owner_reply"))]
    TerminalRun { request: TerminalCommand },
}

pub fn terminal_description()->super::mailbox::LiveDescription {
    super::mailbox::LiveDescription {
        component:"cli".into(),interface:TERMINAL_INTERFACE.into(),version:TERMINAL_VERSION,
        schema:crate::schemas::generated::<TerminalOperation>(),
        response:Some(json!({"x-mrc-operation-results":{"terminal_run":crate::schemas::generated::<TerminalResult>()}})),
        max_response_bytes:Some(1024),
    }
}
impl Validate for LiveCommand { fn validate(&self) -> Result<(), Invalid> {
    match self {
        Self::PickerOpen{candidates}=>validate_candidates(candidates),
        Self::GoalSelect{goal}|Self::WizardOpen{goal:Some(goal)}=>goal.validate(),
        Self::SubmitPrompt{text} if text.trim().is_empty() || text.len()>super::submit::MAX_PROMPT=>Err(Invalid("invalid prompt")),
        Self::Spawn{name}|Self::EnvironmentSwitch{name:Some(name)}=>super::state::identifier(name),
        Self::QueueAppend{goal_id,queue_id,prompt}=>{
            super::state::identifier(goal_id)?;super::state::identifier(queue_id)?;
            if prompt.trim().is_empty()||prompt.len()>super::submit::MAX_PROMPT{return Err(Invalid("invalid prompt"));}Ok(())
        },
        Self::Scratch{goal_id,scope,before}=>{
            super::state::identifier(goal_id)?;
            if before.is_some_and(|n|n<1 || *scope!=ScratchScope::Goal){return Err(Invalid("invalid Goal Scratch cursor"));}
            Ok(())
        },
        Self::Inspect{goal_id,query}=>{super::state::identifier(goal_id)?;if query.len()>4096{return Err(Invalid("inspection selector too long"));}Ok(())},
        Self::GoalCommand{goal_id,action,name,key}=>{
            super::state::identifier(goal_id)?;
            match (action.as_str(),name,key) {
                ("list",None,None)=>Ok(()),
                ("show"|"run",Some(n),None)=>super::state::identifier(n),
                ("run",None,Some(chord)) if !chord.is_empty() && chord.len()<=40 && chord.bytes().all(|b|b.is_ascii_graphic())=>Ok(()),
                _=>Err(Invalid("invalid Goal command action")),
            }
        },
        Self::Consolidate{goal_id}|Self::LastAnswer{goal_id}=>super::state::identifier(goal_id),
        _=>Ok(())
    }
} }
/// Supplied by the composing runtime after allocation. No service discovery or successor lookup.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveBinding { pub consumer_socket: String, pub mailbox_id:super::mailbox::Reference, pub instance_id: TraceId }
impl Validate for LiveBinding {
    fn validate(&self) -> Result<(), Invalid> { super::runtime_gate::socket(self.consumer_socket.as_ref()) }
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MeasurementSnapshot {
    pub trace_id: Option<TraceId>,
    pub view: Measurement,
    pub component: String,
    pub surface: String,
    /// Producer timestamp of the received measurement, absent if none was observed.
    pub timestamp_ms: Option<i64>,
    /// Exactly the received data (or its requested section). Null never means zero.
    pub value: Option<Value>,
    /// Output observation is best-effort and cannot certify complete measurement coverage.
    pub observation_complete: bool,
}
#[derive(Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecCounts {
    pub submissions: u64,
    pub missing: u64,
    pub parse_errors: u64,
    pub unresolved: u64,
    pub functions: u64,
    pub heredocs: u64,
    pub commands: BTreeMap<String, u64>,
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecSnapshot {
    pub trace_id: Option<TraceId>,
    pub reattached: bool,
    pub observation_complete: bool,
    pub counts: ExecCounts,
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecHistory {
    pub goal_id: String,
    pub database_present: bool,
    pub retention_days: i64,
    pub observed_runs: u64,
    pub reattached: bool,
    pub observation_complete: bool,
    pub counts: ExecCounts,
}
pub fn request_schema() -> Value {
    crate::commands::project_requests::<Command,Config>()
}
pub fn response_schema() -> Value {
    let mut response = crate::schemas::product();
    response["x-mrc-operation-results"] = json!({"exec_history":crate::schemas::generated::<ExecHistory>()});
    response
}
pub fn live_description() -> super::mailbox::LiveDescription {
    super::mailbox::LiveDescription {
        component:"cli".into(), interface:LIVE_INTERFACE.into(), version:LIVE_VERSION,
        schema:crate::schemas::generated::<LiveCommand>(),
        response:Some(json!({"x-mrc-operation-results":{
            "measurement":crate::schemas::generated::<MeasurementSnapshot>(),
            "exec_snapshot":crate::schemas::generated::<ExecSnapshot>(),
            "future_settings":crate::schemas::generated::<FutureSettings>(),
            "future_reasoning_set":crate::schemas::generated::<FutureSettings>(),
            "future_reasoning_reset":crate::schemas::generated::<FutureSettings>(),
            "detach":crate::schemas::generated::<DetachRequested>(),
            "picker_open":crate::schemas::generated::<PickerSnapshot>(),
            "picker_status":crate::schemas::generated::<PickerSnapshot>(),
            "picker_dismiss":crate::schemas::generated::<PickerSnapshot>(),
            "goal_selection":crate::schemas::generated::<GoalSelection>(),
            "goal_select":crate::schemas::generated::<GoalSelection>(),
            "goal_choose":crate::schemas::generated::<GoalChosen>(),
            "queue_append":crate::schemas::generated::<SubmissionAccepted>(),
            "goal_previous":crate::schemas::generated::<GoalSelection>(),
            "consolidate":crate::schemas::generated::<SubmissionAccepted>(),
            "scratch":{"type":"object"},"inspect":{"type":"object"},"goal_command":{"type":"object"},
            "last_answer":crate::schemas::generated::<LastAnswer>(),
            "spawn":crate::schemas::generated::<HandoffRequested>(),
            "environment_switch":crate::schemas::generated::<HandoffRequested>(),
            "submit_prompt":crate::schemas::generated::<SubmissionAccepted>(),
            "target":{"type":"object","required":["target","choices"],"properties":{"target":{"type":"string"},"choices":{"type":"array","items":{"type":"string"}}},"additionalProperties":false},
            "edit":{"type":"null"}, "history_previous":{"type":"null"}, "history_next":{"type":"null"}, "command_mode":{"type":"null"}, "insert_mode":{"type":"null"}, "reasoning_mode":{"type":"null"},
            "wizard_open":crate::schemas::generated::<HandoffRequested>()
        }})), max_response_bytes:Some(MAX_RESPONSE),
    }
}
