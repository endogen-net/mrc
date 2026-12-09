//! Common executable contracts: wire types and pure structural validation.
//! Components own operation behavior and effects.

pub mod interfaces;
pub mod codec;
pub mod validation;
pub mod correlation;
pub use correlation::{TraceId, TimestampMs};
pub mod component;
pub mod message;
pub mod execution;
pub mod commands;
pub mod location;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DISCOVERY_VERSION: u8 = 2;

// Optional wire fields must be omitted rather than explicitly null. This is
// shape decoding only; component-owned semantic validation remains separate.
pub fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where D: serde::Deserializer<'de>, T: Deserialize<'de> {
    Option::<T>::deserialize(deserializer)?.map(Some)
        .ok_or_else(|| serde::de::Error::custom("optional field must be omitted, not null"))
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Discovery {
    #[schemars(extend("const" = DISCOVERY_VERSION))]
    pub discovery_version: u8,
    pub component: Component,
    pub contracts: Vec<Contract>,
    /// Supported live interfaces, not available instances or delivery bindings.
    /// Owners reuse the same builders when publishing an instance description.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub live_interfaces: Vec<interfaces::mailbox::LiveDescription>,
}

/// Public responsibility, independent of the selected executable's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComponentRole { Submit, Consolidate, Setup, Auth, Run, Turn, Execute, Tool, Adapter, Artifact, Context, State, Policy, Understanding, Goal, Queue, Flow }

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Component {
    /// Unaligned advertisements omit the role; assemblers must not infer it from names.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub role: Option<ComponentRole>,
    #[schemars(length(min = 1))]
    pub id: String,
    #[schemars(length(min = 1))]
    pub executable: String,
    #[schemars(length(min = 1))]
    pub version: String,
    #[schemars(length(min = 1))]
    pub description: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("allOf" = serde_json::json!([{
    "if":{"required":["execution"]},
    "then":{"required":["response","max_output_bytes"],
        "properties":{"invocation":{"const":["invoke"]},"max_input_bytes":{"minimum":1}}}
}])))]
pub struct Contract {
    /// Semantic command owner, independent of executable or adapter identity.
    /// Required for command projection; never inferred from executable names.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(length(min = 1, max = 128), regex(pattern = "^[A-Za-z0-9_-]+$"))]
    pub owner: Option<String>,
    #[schemars(length(min = 1))]
    pub id: String,
    #[schemars(range(min = 1))]
    pub version: u8,
    /// Arguments to invoke this contract on the configured executable.
    #[schemars(extend("items" = serde_json::json!({"type":"string","not":{"const":"--stream"}})))]
    pub invocation: Vec<String>,
    #[schemars(length(min = 1))]
    pub transport: String,
    pub max_input_bytes: u64,
    /// Optional until the component aligns its output contract. Excludes newline.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(range(min = 1))]
    pub max_output_bytes: Option<u64>,
    /// Component-owned response JSON Schema.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(extend("type" = "object"))]
    pub response: Option<Value>,
    /// JSON Schema 2020-12 with owner-defined command exposure annotations.
    #[schemars(extend("type" = "object"))]
    pub request: Value,
    /// Component-owned configuration subset, supplied at configuration_location.
    #[schemars(extend("type" = "object"))]
    pub configuration: Value,
    #[schemars(length(min = 1))]
    pub configuration_location: String,
    /// Omission means this advertisement has not aligned; never infer semantics.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub execution: Option<execution::ExecutionContract>,
}

/// Generated projections of the authoritative Rust wire definitions.
pub mod schemas;

/// Shared error vocabulary, independent of emitting component.
pub mod error_code;

pub mod tools;

pub mod output;

pub mod report;

pub mod error_store;

pub mod observation;
