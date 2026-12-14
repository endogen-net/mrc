//! One-shot executable tool protocol, owned independently of the model transport.
mod feedback;
pub use feedback::{argument_hint, rejection_message};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub version: u8,
    pub name: String,
    pub description: String,
    pub parameters: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub capture_directory: bool,
    /// Dot-separated config object path accepting an execution-host working-directory default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory_config: Option<String>,
    /// Dot-separated config object path accepting the explicit Host execution-session reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_session_config: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_target: Option<String>,
}
/// A model-visible operation rejection, distinct from failure to deliver a tool
/// product. Tools supply safe, bounded explanations, never raw stderr.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OperationError {
    pub code: crate::message::ErrorCode,
    #[schemars(length(min = 1, max = 4096))]
    pub message: String,
}
impl crate::validation::Validate for OperationError {
    fn validate(&self)->Result<(),crate::validation::Invalid> {
        if !(1..=4096).contains(&self.message.chars().count()) {
            return Err(crate::validation::Invalid("invalid operation error message length"));
        }
        Ok(())
    }
}
/// A known pre-dispatch rejection after the common envelope was validated.
/// This is a delivered operation outcome, not a substitute for an unobserved
/// product or evidence that an already-dispatched operation had no effects.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RejectedResult {
    #[schemars(extend("const" = false))]
    pub result_complete: bool,
    pub error: OperationError,
}

/// Revised one-request envelope. Tools own semantic input/config validation.
pub type Request = crate::component::Request<Value, Value>;
/// Revised stdout product; process completion and stderr are independent.
pub type Product = crate::component::Product<Value>;
pub use crate::{message::ErrorOutcome};


impl crate::validation::Validate for Description {
    fn validate(&self) -> Result<(), crate::validation::Invalid> {
        if self.working_directory_config.as_deref().is_some_and(|key|
            !config_binding_path(key)) {
            return Err(crate::validation::Invalid("invalid working-directory config field"));
        }
        if self.host_session_config.as_deref().is_some_and(|key| !config_binding_path(key)) {
            return Err(crate::validation::Invalid("invalid host-session config field"));
        }
        if let (Some(directory), Some(session)) = (&self.working_directory_config, &self.host_session_config) {
            if directory == session || directory.starts_with(&format!("{session}.")) || session.starts_with(&format!("{directory}.")) {
                return Err(crate::validation::Invalid("overlapping config bindings"));
            }
        }
        if self.runtime_target.as_deref().is_some_and(|s|!crate::interfaces::runtime_gate::target(s)) || self.version != 1 || !crate::validation::valid_tool_name(&self.name)
            || self.description.is_empty() || self.parameters.get("type").and_then(Value::as_str) != Some("object") {
            return Err(crate::validation::Invalid("invalid tool definition"));
        }
        Ok(())
    }
}

fn config_binding_path(path: &str) -> bool {
    path.len() <= 128
        && path.split('.').all(|key| !key.is_empty() && key.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)))
        && !matches!(path.split('.').next(), Some("runtime_gate" | "capture_directory"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validation::Validate;
    use serde_json::json;

    fn description() -> Description {
        serde_json::from_value(json!({"version":1,"name":"arbitrary_tool","description":"Fixture",
            "parameters":{"type":"object"}})).unwrap()
    }

    #[test]
    fn optional_session_metadata_roundtrips_and_accepts_generic_object_paths() {
        let mut tool=description();
        tool.validate().unwrap();
        assert!(serde_json::to_value(&tool).unwrap().get("host_session_config").is_none());
        for path in ["session","runtime.current_session_id","nested.other.session"] {
            tool.host_session_config=Some(path.into());
            tool.validate().unwrap();
            let decoded:Description=serde_json::from_value(serde_json::to_value(&tool).unwrap()).unwrap();
            assert_eq!(decoded.host_session_config.as_deref(),Some(path));
        }
    }

    #[test]
    fn bindings_reject_malformed_reserved_and_overlapping_paths() {
        for path in ["", ".session", "session.", "runtime..session", "with/slash", "a b",
            "runtime_gate", "runtime_gate.session", "capture_directory", "capture_directory.session"] {
            let mut tool=description();
            tool.host_session_config=Some(path.into());
            assert!(tool.validate().is_err(),"{path}");
            tool.host_session_config=None;
            tool.working_directory_config=Some(path.into());
            assert!(tool.validate().is_err(),"{path}");
        }
        for (directory,session) in [("same","same"),("nested","nested.session"),("nested.cwd","nested")] {
            let mut tool=description();
            tool.working_directory_config=Some(directory.into());
            tool.host_session_config=Some(session.into());
            assert!(tool.validate().is_err());
        }
        let mut tool=description();
        tool.working_directory_config=Some("runtime.cwd".into());
        tool.host_session_config=Some("runtime.current_session_id".into());
        tool.validate().unwrap();
    }
}

/// Shared by the Goal and Artifact tool contracts. Their result schema
/// permits both boolean values, unlike the generic pre-dispatch rejection.
pub mod storage {
    pub struct AbsolutePath(pub String);

    #[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub struct RejectedResult {
        pub result_complete: bool,
        pub error: crate::tools::OperationError,
    }
}
