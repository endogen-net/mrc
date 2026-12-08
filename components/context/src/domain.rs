//! Private normalized values, independent of JSON and executable session I/O.
#[derive(Debug)]
pub struct Build {
    pub window: Option<mrc_discovery_protocol::interfaces::context::WindowRequest>,
    pub scope: ScopeId,
    pub prompt: String,
    pub additional_instructions: String,
    pub paths: Vec<mrc_discovery_protocol::location::Location>,
    pub instructions: String,
    pub policies: Vec<PinnedPolicy>,
    pub state: Source,
    pub understanding: Option<Source>,
    pub policy: Option<Source>,
    pub replay: ReplayFormat,
    pub limits: BuildLimits,
}

#[derive(Debug, PartialEq)]
pub struct ScopeId(pub String);
#[derive(Debug, PartialEq)]
pub struct PinnedPolicy {
    pub document: String,
    pub revision: u64,
}
#[derive(Debug, PartialEq)]
pub struct Source {
    pub ssh: Option<mrc_discovery_protocol::interfaces::ssh::Connection>,
    pub command: String,
    pub args: Vec<String>,
    pub database: std::path::PathBuf,
}
#[derive(Debug, PartialEq)]
pub enum ReplayFormat { OpenAiResponsesV1, ConversationV1 }
#[derive(Debug, PartialEq)]
pub struct BuildLimits {
    pub budget_bytes: u64,
    pub max_source_bytes: u64,
    pub history_page_size: u64,
    pub max_history_interactions: u64,
    pub source_timeout_seconds: u64,
    pub build_timeout_seconds: u64,
}

// Dependency representations stop in sources.rs. Opaque provider evidence is
// retained structurally for the replay boundary, never reconstructed.
#[derive(Debug)]
pub enum Evidence {
    Message { role: String, content: serde_json::Value },
    Reasoning,
    ToolCall,
    ToolResult { id: String, result: serde_json::Value },
    Continuation { provider: String, data: serde_json::Value },
}
#[derive(Debug)]
pub struct HistoryRecord {
    pub id: String,
    pub scope: String,
    pub ordinal: u64,
    pub settled: bool,
    pub outcome: Option<String>,
    pub conversation: Vec<Evidence>,
    pub input: serde_json::Value,
    pub response: serde_json::Value,
    pub legacy: bool,
}
pub struct PolicyDocument { pub reference: PinnedPolicy, pub content: String }
pub struct Consolidation {
    pub id: String, pub scope: String, pub revision: u64, pub content: String,
    pub through: u64, pub boundary: Option<String>,
}
pub struct HistoryPage {
    pub entries: Vec<HistoryRecord>, pub through: u64, pub next: Option<u64>,
}
pub struct SourceSnapshot {
    pub notes: Vec<mrc_discovery_protocol::interfaces::state::HistoryNote>,
    pub policies: Vec<PolicyDocument>, pub consolidation: Option<Consolidation>,
    pub history: Vec<HistoryRecord>, pub after: u64, pub through: u64,
    pub bytes: usize,
}

/// Zero denotes no duration deadline; cancellation remains independent.
pub fn deadline(seconds: u64) -> Option<std::time::Instant> {
    (seconds != 0).then(|| std::time::Instant::now() + std::time::Duration::from_secs(seconds))
}

impl SourceSnapshot {
    pub fn raw_after(&self, window:Option<&mrc_discovery_protocol::interfaces::context::WindowRequest>)->u64{
        window.map_or(self.after,|w|self.after.max(self.through.saturating_sub(w.recent)))
    }
}
