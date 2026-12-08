//! Shell-owned internal operation outcome; not a stdout envelope.
use serde::{Serialize, Deserialize};
use serde_json::Value;
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    Failed,
    Cancelled,
    Limit,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Error {
    pub code: String,
    pub message: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Settlement { Uncertain }
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<mrc_discovery_protocol::correlation::TraceId>,
    pub protocol: String,
    pub version: u8,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settlement: Option<Settlement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Error>,
}
impl Response {
    pub fn completed(request_id: Option<String>, result: Value) -> Self {
        Self { trace_id: None, protocol: "mrc-component".into(), version: 1, status: Status::Completed,
            request_id, result: Some(result), error: None, settlement: None, warnings: vec![] }
    }
}
