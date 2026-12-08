//! Prepared input and terminal output. No tool host, context building or next-turn policy.
use crate::Replay;
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use protocol::interfaces::turn::{Role, Message, Effort};
pub use protocol::interfaces::turn::{ReasoningSummary, TextVerbosity, ReasoningContext,
    ReasoningMode, ToolChoiceMode, AllowedToolMode, AllowedTools, ToolChoice, Settings};
pub use protocol::interfaces::turn::{ToolDefinition, Call};
pub type Entry = protocol::interfaces::turn::Entry<Replay>;
#[derive(Debug, Clone, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub(crate) origin: Option<protocol::interfaces::turn::InputOrigin>,
    pub(crate) context: Vec<Entry>,
    pub(crate) settings: Settings,
    pub(crate) tools: Vec<ToolDefinition>,
}
impl Request {
    /// Prepare an in-process turn using the same owned validation as executable input.
    pub fn prepare(context: Vec<Entry>, settings: Settings, tools: Vec<ToolDefinition>) -> Result<Self, Failure> {
        let mut context_value = serde_json::to_value(&context).expect("conversation serializes");
        crate::definitions::context().validate(&mut context_value)?;
        let mut settings_value = serde_json::to_value(&settings).expect("settings serialize");
        crate::definitions::settings().validate(&mut settings_value)?;
        let mut tools_value = serde_json::to_value(&tools).expect("tools serialize");
        crate::definitions::tools().validate(&mut tools_value)?;
        protocol::interfaces::turn::validate_tool_selection(settings.tool_choice.as_ref(), &tools)
            .map_err(|_| Failure::new("input_invalid"))?;
        Ok(Self { origin: None, context, settings, tools })
    }
}
// Only used after the authoritative request definition has validated the whole
// tree. Replay normalization here must not run provider validation a second time.
pub(crate) type WireEntry = protocol::interfaces::turn::Entry<crate::replay::WireReplay>;
pub(crate) fn normalize_entry(entry: WireEntry) -> Entry {
    match entry {
        WireEntry::Message { message } => Entry::Message { message },
        WireEntry::Continuation { continuation } => Entry::Continuation {
            continuation: continuation.normalize(),
        },
        WireEntry::ToolResult { id, output } => Entry::ToolResult { id, output },
    }
}
/// Successful provider-signaled completion; text and calls may coexist.
#[derive(Debug, Clone)]
pub struct Turn {
    pub text: String,
    pub calls: Vec<Call>,
    pub replay: Replay,
    pub usage: Option<Value>,
    pub provider_response: Value,
    pub provider_events:Vec<Value>,
}
#[derive(Debug, Clone)]
pub struct Failure {
    pub report_id:Option<String>,
    pub facts:serde_json::Map<String,Value>,
    pub code: &'static str,
    pub uncertain: bool,
    pub provider_response: Option<Value>,
    pub provider_error: Option<Value>,
    pub provider_events:Vec<Value>,
}
impl Failure {
    pub fn new(code: &'static str) -> Self {
        Self {
            code,
            report_id:None,facts:Default::default(),
            uncertain: false,
            provider_response: None,
            provider_error: None,
            provider_events:vec![],
        }
    }
    pub fn uncertain(code: &'static str) -> Self {
        Self {
            code,
            report_id:None,facts:Default::default(),
            uncertain: true,
            provider_response: None,
            provider_error: None,
            provider_events:vec![],
        }
    }
}
impl Failure {pub fn native(mut self,error:&(dyn std::error::Error+'static))->Self{self.facts.extend(mrc_reporting::native_facts(error));self}}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    Failed,
    Cancelled,
    Limit,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Settlement {
    Uncertain,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Error {
    pub code: String,
    pub message: String,
}
pub type ResultData = protocol::interfaces::turn::ResultData<Replay>;
pub type ResponseResult = protocol::interfaces::turn::ResponseResult<Replay>;
pub use protocol::interfaces::turn::ProviderCompleted;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    #[serde(skip)] pub report_id:Option<String>,
    pub trace_id: Option<protocol::correlation::TraceId>,
    pub protocol: String,
    pub version: u8,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<ResponseResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settlement: Option<Settlement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_response: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_error: Option<Value>,
    pub provider_events:Vec<Value>,
}
impl Outcome {
    pub fn from_result(result: Result<Turn, Failure>) -> Self {
        let mut outcome = Self {
            report_id:None,
            protocol: "mrc-component".into(),
            version: 1,
            status: Status::Completed,
            request_id: None, trace_id: None,
            result: None,
            error: None,
            settlement: None,
            provider_response: None,
            provider_error: None,
            provider_events:vec![],
        };
        match result {
            Ok(t) => {
                outcome.provider_response = Some(t.provider_response);
                outcome.provider_events=t.provider_events;
                outcome.result = Some(ResponseResult::Complete(ResultData {
                    text: t.text,
                    calls: t.calls,
                    continuation: t.replay,
                    usage: t.usage,
                }))
            }
            Err(f) => {
                outcome.report_id=f.report_id.clone();
                outcome.status = if f.uncertain {
                    Status::Failed
                } else if f.code == "cancelled" {
                    Status::Cancelled
                } else if matches!(
                    f.code,
                    "provider_timeout" | "provider_stream_limit" | "response_limit"
                ) {
                    Status::Limit
                } else {
                    Status::Failed
                };
                outcome.settlement = f.uncertain.then_some(Settlement::Uncertain);
                outcome.error = Some(Error {
                    code: f.code.into(),
                    message: failure_message(&f).into(),
                });
                outcome.provider_response = f.provider_response;
                outcome.provider_error = f.provider_error;
                outcome.provider_events=f.provider_events;
            }
        }
        for value in outcome.provider_response.iter_mut()
            .chain(outcome.provider_error.iter_mut()).chain(outcome.provider_events.iter_mut())
        {
            protocol::interfaces::turn::omit_replay_payloads(value);
        }
        outcome
    }
}
fn failure_message(f: &Failure) -> &'static str {
    if f.code == "provider_stream_incomplete" {
        return "Provider stream ended before completion. No final answer was confirmed.";
    }
    if f.uncertain {
        return "Provider outcome could not be established";
    }
    match f.code {
        "provider_retry_withheld" => "Automatic retry withheld by provider retry guidance",
        "cancelled" => "Operation cancelled before provider submission",
        "provider_timeout" => "Provider request deadline exceeded",
        "provider_stream_limit" => "Provider stream exceeded the declared byte limit",
        "response_limit" => "Serialized result exceeded the declared response byte limit",
        "input_invalid" => "Request does not satisfy the Turn contract",
        "credentials_invalid" => "Credentials are invalid or expired",
        "credentials_expired" => "Access credential expired before dispatch; no renewal source supplied a valid replacement",
        "tool_definition_invalid" => "Tool definition is invalid",
        "observation_invalid" => "Observation configuration is invalid",
        "http_client_failed" => "HTTP client could not be constructed",
        "provider_access_denied" => "Provider denied access",
        "provider_rate_or_usage_limit" => {
            "Provider rejected the request due to a rate or usage limit"
        }
        "provider_request_rejected" => "Provider rejected the request",
        "provider_http_failure" => "Provider returned an unsuccessful HTTP status",
        "provider_response_failed" => "Provider reported request failure",
        "provider_response_incomplete" => "Provider reported incomplete output",
        "provider_output_unsupported" => "Provider completed with unsupported output",
        _ => "Turn could not produce a valid result",
    }
}

#[cfg(test)]
pub(crate) trait CompleteResult { fn complete(&self) -> &ResultData; }
#[cfg(test)]
impl CompleteResult for ResponseResult {
    fn complete(&self) -> &ResultData {
        match self {
            Self::Complete(result) => result,
            _ => panic!("not a completed result"),
        }
    }
}

/// Public output shapes are shared with Turn's consumers.
pub fn response_schema() -> Value {
    protocol::interfaces::turn::stream_schema()
}

#[cfg(test)]
mod outcome_tests {
    use super::*;
    #[test]
    fn settlement_evidence_takes_precedence_over_cancellation_and_limits() {
        for code in ["cancelled", "provider_timeout", "provider_stream_limit"] {
            let out = Outcome::from_result(Err(Failure::uncertain(code)));
            assert_eq!(out.status, Status::Failed);
            assert_eq!(out.settlement, Some(Settlement::Uncertain));
            let wire = serde_json::to_value(out).unwrap();
            assert_eq!(wire["protocol"], "mrc-component");
            assert_eq!(wire["error"]["code"], code);
            assert!(wire["error"]["message"].as_str().unwrap().len() <= 512);
            for absent in [
                "result",
                "request_id",
                "request_uncertain",
                "text",
                "continuation",
            ] {
                assert!(wire.get(absent).is_none());
            }
        }
        assert_eq!(
            Outcome::from_result(Err(Failure::new("cancelled"))).status,
            Status::Cancelled
        );
        for code in ["provider_timeout", "provider_stream_limit"] {
            let out = Outcome::from_result(Err(Failure::new(code)));
            assert_eq!(out.status, Status::Limit);
            assert!(out.settlement.is_none());
        }
        let out = Outcome::from_result(Err(Failure::new("provider_rate_or_usage_limit")));
        assert_eq!(out.status, Status::Failed);
    }
}

#[cfg(test)]
mod failure_message_tests {
    use super::*;
    #[test]
    fn incomplete_stream_explains_missing_confirmation_without_claiming_failure_of_provider_work() {
        let failure = Failure::uncertain("provider_stream_incomplete");
        assert!(failure.uncertain);
        assert_eq!(failure_message(&failure), "Provider stream ended before completion. No final answer was confirmed.");
        assert_eq!(failure_message(&Failure::uncertain("provider_stream_interrupted")), "Provider outcome could not be established");
    }
}

impl Outcome {
    /// A delivered provider refusal is application data, never a process failure.
    pub fn provider_exchange_completed(&self)->bool {
        self.settlement.is_none() && (self.status==Status::Completed ||
            ((self.provider_response.is_some()||self.provider_error.is_some()) && self.error.as_ref().is_some_and(|e|matches!(e.code.as_str(),
                "provider_access_denied"|"provider_rate_or_usage_limit"|"provider_request_rejected"|"provider_http_failure"|
                "provider_response_failed"|"provider_response_incomplete"|"provider_retry_withheld"|"provider_stream_error"))))
    }
}
