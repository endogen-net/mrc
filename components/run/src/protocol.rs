//! Version-1 one-shot wire shapes; all paths refer to their endpoint host.
use crate::core::Outcome as Summary;
use ::mrc_wire_artifact::artifact::{ArtifactOptions};
use ::mrc_wire_provider::turn::{Entry, Settings};
use serde::Serialize;
use std::path::PathBuf;
pub use ::protocol::interfaces::invocation::Endpoint;
/// Component-owned values established by Input; not a wire serialization shape.
pub struct Request {
    pub output_targets: Vec<::protocol::output::Target>,
    pub result_delivery: ::protocol::output::ResultDelivery,
    pub trace_id: ::protocol::correlation::TraceId,
    pub request_id: Option<String>,
    pub tool_targets:std::collections::BTreeMap<String,::mrc_wire_session::run::ToolAccess>,
    pub history_window:Option<::mrc_wire_session::run::PreparedWindow>,
    pub turn_number: Option<u64>,
    pub credentials: ::mrc_wire_session::run::CredentialSelection,
    pub mailbox:Option<::protocol::interfaces::mailbox::Binding>,
    pub return_context:bool,
    pub include_evidence:bool,
    pub history: Vec<crate::core_contract::Entry<serde_json::Value>>,
    pub items: Vec<crate::core_contract::Entry<serde_json::Value>>,
    pub output_mode: ::mrc_wire_provider::turn::OutputMode,
    pub settings: Settings,
    pub turn_endpoint: Endpoint,
    pub response_url: Option<String>,
    pub execute_endpoint: Endpoint,
    pub tool_binaries: Vec<PathBuf>,
    pub runtime: ::protocol::interfaces::runtime_gate::Routes,
    pub workdir: Option<String>,
    pub tool_config: std::collections::BTreeMap<String,serde_json::Value>,
    pub artifact: Option<ArtifactOptions>,
    pub recording: Option<crate::recording::Config>,
    pub max_turns: Option<usize>,
    pub max_tool_calls: Option<usize>,
    pub tool_call_bytes: usize,
    pub tool_interaction_window: usize,
    pub tool_result_bytes: usize,
    pub replay_limits: [usize; 3],
    pub dynamic_reasoning: bool,
    pub request_timeout_seconds: u64,
    pub tool_timeout_seconds: u64,
}

// Conversion only: required/unknown fields and defaults are enforced by the
// authoritative definition before this representation is constructed.
use ::mrc_wire_session::run::Config as PreparedConfig;
impl Request {
    pub(crate) fn from_value(
        mut value: serde_json::Value,
    ) -> Result<Self, crate::core_contract::Failure> {
        if let Err(failure) = crate::contract::normalize(&mut value) {
            crate::contract::erase(&mut value);
            return Err(failure);
        }
        let envelope = value.as_object_mut().expect("validated envelope");
        let trace_id = serde_json::from_value(envelope.remove("trace_id").expect("validated trace")).expect("validated trace");
        let request_id = envelope
            .remove("request_id")
            .map(|v| v.as_str().unwrap().to_owned());
        let output_targets=serde_json::from_value(envelope.remove("output_targets").expect("normalized targets")).expect("validated targets");
        let result_delivery=serde_json::from_value(envelope.remove("result_delivery").expect("normalized delivery")).expect("validated delivery");
        let tool_targets=envelope["input"].get("tool_targets").map(|v|serde_json::from_value(v.clone()).expect("validated target families")).unwrap_or_default();
        let history_window=envelope["input"].get("history_window").map(|v|serde_json::from_value(v.clone()).expect("validated history window"));
        let turn_number=envelope["input"]["turn_number"].as_u64();
        let items: Vec<Entry> = serde_json::from_value(envelope["input"]["items"].take()).expect("validated items");
        let history: Vec<Entry> = serde_json::from_value(
            envelope
                .remove("input")
                .unwrap()
                .get_mut("history")
                .unwrap()
                .take(),
        )
        .expect("validated history");
        let prepared: PreparedConfig = serde_json::from_value(envelope.remove("config").unwrap())
            .map_err(|_| crate::core_contract::Failure::new("input_invalid"))?;
        use crate::core_contract::Entry as OwnedEntry;
        Ok(Self {
            trace_id,
            request_id,
            output_targets, result_delivery, tool_targets,history_window, turn_number,
            items: items.into_iter().map(|entry| match entry {
                Entry::Message {message} => OwnedEntry::Message(message),
                Entry::Continuation {continuation} => OwnedEntry::Turn(continuation),
                Entry::ToolResult {id,output} => OwnedEntry::ToolResult {id,output},
            }).collect(),
            credentials: prepared.credentials,
            mailbox:envelope.remove("mailbox").map(|v|serde_json::from_value(v).expect("validated binding")),
            return_context:prepared.return_context,
            include_evidence:prepared.include_evidence,
            history: history
                .into_iter()
                .map(|entry| match entry {
                    Entry::Message { message } => OwnedEntry::Message(message),
                    Entry::Continuation { continuation } => OwnedEntry::Turn(continuation),
                    Entry::ToolResult { id, output } => OwnedEntry::ToolResult { id, output },
                })
                .collect(),
            output_mode: prepared.execution.output_mode,
            settings: prepared.execution.settings,
            turn_endpoint: prepared.execution.turn_endpoint,
            response_url: prepared.execution.response_url,
            execute_endpoint: prepared.execution.execute_endpoint,
            tool_binaries: prepared.execution.tool_binaries,
            tool_config:prepared.execution.tool_config,
                workdir:prepared.execution.workdir,
            runtime:prepared.execution.runtime,
            artifact: prepared.execution.artifact,
            recording: prepared.recording,
            max_turns: prepared.execution.max_turns,
            max_tool_calls: prepared.execution.max_tool_calls,
            tool_call_bytes: prepared.execution.tool_call_bytes,
            tool_interaction_window: prepared.execution.tool_interaction_window,
            tool_result_bytes: prepared.execution.tool_result_bytes,
            replay_limits: [prepared.execution.assistant_message_window, prepared.execution.reasoning_summary_window, prepared.execution.encrypted_reasoning_window],
            dynamic_reasoning: prepared.execution.dynamic_reasoning,
            request_timeout_seconds: prepared.execution.request_timeout_seconds,
            tool_timeout_seconds: prepared.execution.tool_timeout_seconds,
        })
    }
}
pub use ::mrc_wire_session::run::TurnArtifact;
#[derive(Serialize)]
pub struct Outcome {
    pub version: u8,
    pub run_id: String,
    pub summary: Summary,
    pub evidence: Option<::mrc_wire_session::run::Evidence>,
    #[serde(skip)]
    pub links:crate::dependency_records::Links,
    #[serde(skip_serializing_if="Option::is_none")]
    pub recording: Option<crate::recording::Status>,
}

/// Run's required machine response. Internal coordination status is not a wire contract.
#[derive(Serialize)]
pub struct Response {
    #[serde(skip)]
    pub cancel_work_stopped:bool,
    #[serde(skip)]
    pub links:crate::dependency_records::Links,
    pub trace_id: ::protocol::correlation::TraceId,
    pub protocol: &'static str,
    pub version: u8,
    #[serde(skip)]
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip)]
    pub error: Option<Error>,
    #[serde(skip)]
    pub settlement: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<ResponseResult>,
}
#[derive(Serialize)]
pub struct Error {
    pub code: &'static str,
    pub message: &'static str,
}
pub type ResponseResult=::mrc_wire_session::run::ResponseResult<crate::recording::Status,crate::core::ErrorDetails>;
pub type Undeliverable=::mrc_wire_session::run::Undeliverable<crate::recording::Status>;
pub type ResultData = ::mrc_wire_session::run::ResultData<crate::recording::Status,crate::core::ErrorDetails>;
impl Response {
    pub fn rejected(failure: crate::core_contract::Failure, request_id: Option<String>, trace_id: ::protocol::correlation::TraceId) -> Self {
        Self {
            cancel_work_stopped:false,
            links:Default::default(),
            trace_id,
            protocol: "mrc-component",
            version: 1,
            status: "failed",
            request_id,
            error: Some(Error {
                code: failure.code,
                message: crate::core_contract::failure_message(failure.code),
            }),
            settlement: None,
            result: None,
        }
    }
    /// Build completion independently of optional diagnostic evidence. Recording
    /// has already received canonical evidence; omission is explicit, not truncation.
    pub fn from_outcome(out: Outcome, request_id: Option<String>, trace_id: ::protocol::correlation::TraceId) -> Self {
        let summary = out.summary;
        Self {
            cancel_work_stopped:false,
            links:out.links,
            trace_id,
            protocol: "mrc-component",
            version: 1,
            status: if summary.effects_uncertain {
                "failed"
            } else if summary.status == "final" {
                "completed"
            } else {
                summary.status
            },
            request_id,
            error: summary.error.map(|code| Error {
                code,
                message: crate::core_contract::failure_message(code),
            }),
            settlement: summary.effects_uncertain.then_some("uncertain"),
            result: Some(ResponseResult::Complete(ResultData {
                output_format:None,
                refusal:None,
                carry_forward:None,
                result_complete: summary.status == "final",
                run_id: out.run_id,
                texts: summary.texts,
                turns: summary.turns,
                tool_calls_completed: summary.tool_calls_completed,
                evidence: out.evidence,
                recording:out.recording,
                error_details: summary.error_details,
            })),
        }
    }
}

/// Discovery uses the public product API, not a second response definition.
pub fn response_schema() -> serde_json::Value {
    ::mrc_wire_session::run::product_schema()
}
