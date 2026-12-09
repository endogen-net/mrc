//! Source context passed to a foreground launcher. A destination chooses how to use it.
use super::invocation::Endpoint;
use crate::validation::{Invalid, Validate};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
pub const MAX_CONTEXT: usize = 65536;

#[derive(Serialize, Deserialize)]
pub struct Handoff {
    pub entry_name: Option<String>,
    pub entry_path: std::path::PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools_config: Option<std::path::PathBuf>,
    #[serde(flatten)]
    pub origin: Origin,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    pub endpoint: Endpoint,
    pub config: Value,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalReference {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub id: String,
    pub name: String,
    pub runtime: String,
    pub scope_id: String,
    pub account: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub version: u32,
    pub goal: Option<GoalReference>,
    pub activity_id: Option<crate::TraceId>,
    pub host_socket: Option<String>,
    pub broker_socket: Option<String>,
    /// Public command interfaces on their explicitly declared hosts, not inferred from local PATH.
    pub interfaces: BTreeMap<String, Interface>,
    pub runtime_directory: String,
    pub error_socket: Option<String>,
}
impl Validate for Origin {
    fn validate(&self) -> Result<(), Invalid> {
        if self.version != 1 {
            return Err(Invalid("unsupported source handoff version"));
        }
        if let Some(g) = &self.goal {
            super::state::identifier(&g.id)?;
            super::state::identifier(&g.scope_id)?;
            super::submit::runtime_reference(&g.runtime)?;
        }
        for (name, interface) in &self.interfaces {
            if !matches!(name.as_str(), "goal" | "setup" | "state") || !interface.config.is_object()
            {
                return Err(Invalid("unsupported inspection interface"));
            }
            super::invocation::endpoint(&interface.endpoint)?;
            let object = interface.config.as_object().expect("checked object");
            match name.as_str() {
                "setup" => {
                    // Setup owns this contract; keep the source bindings intact.
                    let config: super::setup::Config =
                        serde_json::from_value(interface.config.clone())
                            .map_err(|_| Invalid("invalid Setup inspection configuration"))?;
                    config.validate()?;
                }
                "goal" | "state" => {
                    if object.len() != 1
                        || object
                            .get("database_path")
                            .and_then(Value::as_str)
                            .is_none()
                    {
                        return Err(Invalid("inspection requires only database_path"));
                    }
                    if let Some(path) = object["database_path"].as_str().filter(|p| !p.is_empty()) {
                        super::invocation::absolute(path)?;
                    }
                }
                _ => {}
            }
        }
        for path in [&self.host_socket, &self.broker_socket, &self.error_socket]
            .into_iter()
            .flatten()
        {
            super::runtime_gate::socket(path.as_ref())?;
        }
        if !self.runtime_directory.is_empty() {
            super::invocation::absolute(&self.runtime_directory)?;
        }
        if serde_json::to_vec(self)
            .map_err(|_| Invalid("invalid source handoff"))?
            .len()
            > MAX_CONTEXT
        {
            return Err(Invalid("source handoff exceeds bound"));
        }
        Ok(())
    }
}
