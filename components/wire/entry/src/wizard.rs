//! Reference-only CLI → standalone Wizard investigation handoff. No credentials or transcript.
#[cfg(test)]
use super::invocation::Endpoint;
pub use super::handoff::{GoalReference, Interface, Origin as Investigation, MAX_CONTEXT};
use crate::validation::{Invalid, Validate};
use serde::{Deserialize, Serialize};

/// Local Wizard host protocol, independent of the ordinary MRC runtime.
pub const HOST_VERSION: u32 = 7;
pub const MAX_HOST_FRAME: usize = 2 * 1024 * 1024;

/// Presentation intent, not ANSI or rendered terminal data. The attached UI owns
/// palette selection, Markdown projection and terminal capability checks.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutputStyle { Heading, Prompt, Model, Info, Success, Warning, Error, Detail }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OutputEvent {
    Text { text: String, style: Option<OutputStyle> },
    Markdown { text: String },
    MarkdownEnd,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    #[serde(default)] pub setup: bool,
    pub model: Option<String>,
    pub auth_directory: Option<String>,
    pub history_directory: Option<String>,
    pub runtime_client_config: Option<String>,
    pub tools_config: Option<String>,
    /// Per-interaction caller budgets; omission/null means no count limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_calls: Option<usize>,
}

/// UI conversation selection, not a State scope or an execution-session ID.
/// Goal-aware clients resolve the stable Goal ID; Wizard does not resolve Goals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Conversation {
    Named { name: String },
    Goal { id: String },
}
impl Default for Conversation {
    fn default() -> Self { Self::Named { name: "default".into() } }
}
impl Validate for Conversation {
    fn validate(&self) -> Result<(), Invalid> {
        match self {
            Self::Named { name } if !name.is_empty() && name.len() <= 48
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) => Ok(()),
            Self::Named { .. } => Err(Invalid("invalid Wizard daemon name")),
            Self::Goal { id } => super::state::identifier(id),
        }
    }
}
impl Conversation {
    /// Reference refresh cannot silently retarget an existing conversation.
    pub fn validate_investigation(&self, investigation: Option<&Investigation>) -> Result<(), Invalid> {
        self.validate()?;
        if let Some(target) = investigation {
            target.validate()?;
            if let Some(goal) = &target.goal {
                if !matches!(self, Self::Goal { id } if id == &goal.id) {
                    return Err(Invalid("Goal investigation requires its matching Wizard conversation"));
                }
            }
        }
        Ok(())
    }
}

/// Startup handoff over a private inherited pipe, never credentials or saved conversation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub conversation: Conversation,
    pub selection: Selection,
    pub account: String,
    pub model: String,
    pub investigation: Option<Investigation>,
    pub handoff_failure: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostRequest {
    Hello { version: u32 },
    Attach { conversation: Conversation, selection: Selection, investigation: Option<Investigation> },
    Poll { after: u64 },
    Detach,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostResponse {
    Ready { version: u32, instance: String },
    Attached { model: String, history: String, directory: String, live: super::wizard_live::Binding,
        /// Interactions retained at the latest settled boundary, not journal records or model turns.
        context_interactions: usize, busy: bool, goal_name: Option<String> },
    /// Cursor counts complete presentation events, never bytes or ANSI fragments.
    Output { events: Vec<OutputEvent>, next: u64, omitted: bool, more: bool, busy: bool },
    Accepted,
    Failed { message: String },
}

impl Validate for Selection {
    fn validate(&self) -> Result<(), Invalid> {
        if self.max_turns == Some(0) { return Err(Invalid("Wizard max_turns must be positive when selected")); }
        if let Some(model) = &self.model {
            if model.is_empty() || model.len() > 256 || model.chars().any(char::is_control) { return Err(Invalid("invalid Wizard model")); }
        }
        for path in [&self.auth_directory, &self.history_directory, &self.runtime_client_config, &self.tools_config].into_iter().flatten() {
            super::invocation::absolute(path)?;
        }
        Ok(())
    }
}
impl Validate for Launch {
    fn validate(&self) -> Result<(), Invalid> {
        self.conversation.validate_investigation(self.investigation.as_ref())?;
        self.selection.validate()?;
        Selection { model: Some(self.model.clone()), ..Default::default() }.validate()?;
        if self.account.is_empty() || self.account.len() > 256 || self.account.chars().any(char::is_control) { return Err(Invalid("invalid Wizard auth account")); }
        if self.handoff_failure.as_ref().is_some_and(|e| e.len() > MAX_CONTEXT) { return Err(Invalid("Wizard handoff error exceeds bound")); }
        Ok(())
    }
}
impl Validate for HostRequest {
    fn validate(&self) -> Result<(), Invalid> {
        match self {
            Self::Hello { version } if *version != HOST_VERSION => Err(Invalid("unsupported Wizard host version")),
            Self::Attach { conversation, selection, investigation } => {
                conversation.validate_investigation(investigation.as_ref())?;
                selection.validate()?;
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_protocol_is_strict_bounded_and_independent() {
        for request in [HostRequest::Hello { version: HOST_VERSION }, HostRequest::Attach { conversation: Conversation::default(), selection: Selection::default(), investigation: None }, HostRequest::Poll { after: 0 }, HostRequest::Detach] {
            request.validate().unwrap();
            let round_trip: HostRequest = serde_json::from_value(serde_json::to_value(request).unwrap()).unwrap();
            round_trip.validate().unwrap();
        }
        assert!(HostRequest::Hello { version: HOST_VERSION + 1 }.validate().is_err());
        assert!(Selection { tools_config: Some("relative/tools.json".into()), ..Default::default() }.validate().is_err());
        assert!(serde_json::from_value::<HostRequest>(serde_json::json!({"operation":"stop","force":true})).is_err());
        assert!(serde_json::from_value::<Launch>(serde_json::json!({"conversation":{"kind":"named","name":"default"},"selection":{},"account":"fixture","model":"fixture","investigation":null,"handoff_failure":null,"credentials":"forbidden"})).is_err());
        assert!(serde_json::from_value::<HostRequest>(serde_json::json!({"operation":"attach","selection":{},"investigation":null})).is_err());
    }
    #[test]
    fn goal_association_is_explicit_and_cannot_be_changed_by_investigation() {
        let a = Conversation::Goal { id: "goal-a".into() };
        let b = Conversation::Goal { id: "goal-b".into() };
        let mut target = empty();
        target.goal = Some(GoalReference { session_id:None,id: "goal-a".into(), name: "/a".into(), runtime: "local".into(), scope_id: "unrelated-state-scope".into(), account: None });
        a.validate_investigation(Some(&target)).unwrap();
        b.validate_investigation(None).unwrap();
        assert!(b.validate_investigation(Some(&target)).is_err());
        assert!(Conversation::default().validate_investigation(Some(&target)).is_err());
        target.goal.as_mut().unwrap().name = "/renamed-a".into();
        a.validate_investigation(Some(&target)).unwrap();
        let request = HostRequest::Attach { conversation: a, selection: Selection::default(), investigation: Some(target) };
        request.validate().unwrap();
        let value = serde_json::to_value(request).unwrap();
        serde_json::from_value::<HostRequest>(value).unwrap().validate().unwrap();
        assert!(Conversation::Named { name: "../invalid".into() }.validate().is_err());
        assert!(Conversation::Goal { id: "".into() }.validate().is_err());
    }
    fn empty() -> Investigation {
        Investigation {
            version: 1,
            goal: None,
            activity_id: None,
            host_socket: None,
            broker_socket: None,
            interfaces: Default::default(),
            runtime_directory: String::new(),
            error_socket: None,
        }
    }
    #[test]
    fn rejects_versions_and_secret_bearing_config() {
        let mut t = empty();
        t.version = 2;
        assert!(t.validate().is_err());
        t.version = 1;
        t.interfaces.insert(
            "setup".into(),
            Interface {
                endpoint: Endpoint {
                    client: None,
                    command: "/bin/true".into(),
                    args: vec![],
                    ssh: None,
                    discovery: None,
                },
                config: serde_json::json!({"token":"not allowed"}),
            },
        );
        assert!(t.validate().is_err());
    }
    #[test]
    fn empty_installation_context_round_trips() {
        let t = empty();
        t.validate().unwrap();
        let t: Investigation = serde_json::from_value(serde_json::to_value(t).unwrap()).unwrap();
        t.validate().unwrap();
    }
}
