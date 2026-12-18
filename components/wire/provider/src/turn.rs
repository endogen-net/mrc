//! Turn conversation and completed-result shapes. Provider replay content remains opaque.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use crate::validation::{Invalid, Validate};
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Developer,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub role: Role,
    pub content: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
}
/// Append a Responses configuration change at its original position in live
/// input. Keeping the original request settings preserves the earlier prefix.
pub fn effort_update(effort: &Effort) -> Value {
    serde_json::json!({"version":1,"provider":"openai_responses","output":[
        {"type":"configuration_update","reasoning":{"effort":effort}}
    ]})
}

#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub id: String,
    pub name: String,
    #[serde(deserialize_with="Value::deserialize")]
    #[schemars(required)]
    pub arguments: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResultData<R = Value> {
    pub text: String,
    pub calls: Vec<Call>,
    pub continuation: R,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub usage: Option<Value>,
}

pub use crate::validation::valid_tool_name;
impl Validate for ToolDefinition {
    fn validate(&self) -> Result<(), Invalid> {
        if !valid_tool_name(&self.name) || self.description.is_empty()
            || !self.parameters.is_object() || self.parameters["type"] != "object" {
            return Err(Invalid("invalid tool definition shape"));
        }
        Ok(())
    }
}
impl Validate for Call {
    fn validate(&self) -> Result<(), Invalid> {
        if self.id.is_empty() || self.name.is_empty() {
            return Err(Invalid("invalid tool call shape"));
        }
        Ok(())
    }
}
impl<R: Serialize> Validate for ResultData<R> {
    fn validate(&self) -> Result<(), Invalid> {
        if serde_json::to_value(&self.continuation).map_err(|_| Invalid("invalid continuation shape"))?.is_null() {
            return Err(Invalid("null continuation"));
        }
        let mut ids = std::collections::HashSet::new();
        for call in &self.calls {
            call.validate()?;
            if !ids.insert(&call.id) { return Err(Invalid("duplicate tool call id")); }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningSummary {
    None,
    Concise,
    Detailed,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextVerbosity {
    Low,
    Medium,
    High,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningContext {
    CurrentTurn,
    AllTurns,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningMode {
    Standard,
    Pro,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolChoiceMode {
    Auto,
    None,
    Required,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AllowedToolMode {
    Auto,
    Required,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AllowedTools {
    pub mode: AllowedToolMode,
    pub tools: Vec<String>,
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum ToolChoice {
    Mode(ToolChoiceMode),
    Function { function: String },
    Allowed { allowed: AllowedTools },
}
/// Native answer format, separate from instructions and conversation content.
/// Schema capabilities are left to the selected provider; no local schema validation.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum OutputFormat {
    Text,
    JsonSchema {
        name: String,
        schema: serde_json::Value,
        strict: bool,
    },
}
#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[schemars(length(min = 1))]
    pub model: String,
    pub instructions: String,
    pub reasoning_effort: Effort,
    pub reasoning_summary: ReasoningSummary,
    pub reasoning_context: ReasoningContext,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub reasoning_mode: Option<ReasoningMode>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub text_verbosity: Option<TextVerbosity>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub output_format: Option<OutputFormat>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub tool_choice: Option<ToolChoice>,
    /// Allow multiple calls in a provider response; Run still executes them sequentially.
    #[serde(default = "default_parallel_tool_calls")]
    pub parallel_tool_calls: bool,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(range(min = 1))]
    pub max_output_tokens: Option<u64>,
}

fn default_parallel_tool_calls() -> bool { true }

impl Validate for Settings {
    fn validate(&self) -> Result<(), Invalid> {
        if self.model.is_empty() || self.max_output_tokens == Some(0) {
            return Err(Invalid("invalid turn settings shape"));
        }
        if let Some(choice) = &self.tool_choice { choice.validate()?; }
        Ok(())
    }
}
impl Validate for ToolChoice {
    fn validate(&self) -> Result<(), Invalid> {
        match self {
            Self::Mode(_) => Ok(()),
            Self::Function { function } if valid_tool_name(function) => Ok(()),
            Self::Allowed { allowed } => {
                let mut seen = std::collections::HashSet::new();
                if allowed.tools.is_empty() || allowed.tools.iter().any(|name|
                    !valid_tool_name(name) || !seen.insert(name)) {
                    return Err(Invalid("invalid allowed tools shape"));
                }
                Ok(())
            }
            _ => Err(Invalid("invalid selected tool name")),
        }
    }
}
/// Named selections must refer to definitions supplied with this invocation.
/// Provider capabilities and model support are not protocol shape checks.
pub fn validate_tool_selection(choice: Option<&ToolChoice>, tools: &[ToolDefinition]) -> Result<(), Invalid> {
    let known = |name: &str| tools.iter().any(|tool| tool.name == name);
    if let Some(choice) = choice {
        choice.validate()?;
        let valid = match choice {
            ToolChoice::Mode(_) => true,
            ToolChoice::Function { function } => known(function),
            ToolChoice::Allowed { allowed } => allowed.tools.iter().all(|name| known(name)),
        };
        if !valid { return Err(Invalid("selected tool is not supplied")); }
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Entry<R = Value> {
    Message { message: Message },
    Continuation { continuation: R },
    ToolResult { id: String, #[serde(deserialize_with="Value::deserialize")]
    #[schemars(required)] output: Value },
}

/// Transient invocation material; never part of a product or retained history.
#[derive(Clone, Serialize, Deserialize, zeroize::Zeroize, zeroize::ZeroizeOnDrop, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    #[schemars(length(min = 1))]
    #[schemars(extend("x-mrc-sensitive" = true))]
    pub access_token: String,
    #[schemars(extend("x-mrc-sensitive" = true))]
    pub expires_at: u64,
}
/// Origin of the prepared prefix. Measurement/correlation only; never provider input.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputOrigin {
    pub initial_entries: usize,
    #[schemars(range(min = 1))]
    pub invocation: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub origin: Option<InputOrigin>,
    #[schemars(length(min = 1))]
    pub context: Vec<Entry>,
    #[serde(default)]
    pub tools: Vec<ToolDefinition>,
}
/// Output selection is independent of the provider's SSE transport. Existing
/// callers receive exactly one terminal product unless streaming is selected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    #[default]
    Single,
    Stream,
}
impl OutputMode {
    pub fn is_single(&self) -> bool { *self == Self::Single }
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Select streaming stdout frames explicitly; omission keeps one product.
    #[serde(default, skip_serializing_if = "OutputMode::is_single")]
    pub output_mode: OutputMode,
    #[schemars(extend("x-mrc-sensitive" = true))]
    pub credentials: Credentials,
    /// Optional renewal route interpreted on the Turn host; private invocation
    /// material, never provider input, products or retained conversation.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable, extend("x-mrc-sensitive" = true))]
    pub credential_source: Option<super::auth::CredentialSource>,
    pub settings: Settings,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub response_url: Option<String>,
    #[serde(default = "default_timeout")]
    #[schemars(range(min = 1, max = 3600))]
    pub request_timeout_seconds: u64,
    /// Provider input tokens at which to compact the live Responses context.
    #[serde(default = "default_compact_threshold")]
    #[schemars(range(min = 1000))]
    pub compact_threshold: usize,
}

pub const MIN_COMPACT_THRESHOLD: usize = 1_000;
pub fn default_compact_threshold() -> usize { 100_000 }

pub const DEFAULT_TIMEOUT_SECONDS: u64 = 0;
fn default_timeout() -> u64 { DEFAULT_TIMEOUT_SECONDS }
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Request(pub crate::component::Request<Input, Config>);
impl Validate for Request {
    fn validate(&self) -> Result<(), Invalid> {
        self.0.validate()?;
        if self.0.operation != "turn" || self.0.input.context.is_empty()
            || self.0.config.compact_threshold < MIN_COMPACT_THRESHOLD
            || !(0..=3600).contains(&self.0.config.request_timeout_seconds) {
            return Err(Invalid("invalid turn invocation shape"));
        }
        if self.0.input.origin.is_some_and(|origin| origin.invocation == 0 || origin.initial_entries > self.0.input.context.len()) {
            return Err(Invalid("invalid input origin"));
        }
        let credentials = &self.0.config.credentials;
        if credentials.access_token.is_empty() || credentials.access_token.chars().any(char::is_control) {
            return Err(Invalid("invalid credential shape"));
        }
        self.0.config.settings.validate()?;
        if let Some(source) = &self.0.config.credential_source { source.validate()?; }
        let mut names = std::collections::HashSet::new();
        for tool in &self.0.input.tools {
            tool.validate()?;
            if !names.insert(&tool.name) { return Err(Invalid("duplicate tool name")); }
        }
        for entry in &self.0.input.context {
            match entry {
                Entry::Continuation { continuation } if continuation.is_null() => return Err(Invalid("null continuation")),
                Entry::ToolResult { id, .. } if id.is_empty() => return Err(Invalid("empty tool result id")),
                _ => {},
            }
        }
        validate_tool_selection(self.0.config.settings.tool_choice.as_ref(), &self.0.input.tools)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderCompleted { #[schemars(extend("const" = true))] pub provider_completed: bool }
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ResponseResult<R = Value> {
    Complete(ResultData<R>),
    Undeliverable(ProviderCompleted),
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, bound(deserialize = "R: Deserialize<'de>"))]
pub struct Evidence<R = Value> {
    pub result_complete: bool,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub turn: Option<ResponseResult<R>>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub provider_response: Option<serde_json::Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_events: Vec<Value>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub provider_error: Option<serde_json::Map<String, Value>>,
}
impl<R: Serialize> Validate for Evidence<R> {
    fn validate(&self) -> Result<(), Invalid> {
        match &self.turn {
            Some(ResponseResult::Complete(result)) => result.validate()?,
            Some(ResponseResult::Undeliverable(marker)) if !marker.provider_completed => return Err(Invalid("invalid completion marker")),
            _ => {},
        }
        if self.result_complete && !matches!(self.turn, Some(ResponseResult::Complete(_))) {
            return Err(Invalid("completed product lacks turn"));
        }
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent, bound(deserialize = "R: Deserialize<'de>"))]
pub struct Product<R = Value>(pub crate::component::Product<Evidence<R>>);
impl<R: Serialize> Validate for Product<R> {
    fn validate(&self) -> Result<(), Invalid> { self.0.validate() }
}

impl<R:Serialize> Validate for Entry<R> {
 fn validate(&self)->Result<(),Invalid> {
  match self {
   Self::Continuation {continuation} if serde_json::to_value(continuation).map_err(|_|Invalid("invalid continuation shape"))?.is_null()=>Err(Invalid("null continuation")),
   Self::ToolResult {id,..} if id.is_empty()=>Err(Invalid("empty tool result id")),
   _=>Ok(()),
  }
 }
}

/// Discovery projects the same invocation types used by both ends. Provider
/// replay contents and endpoint availability are deliberately not wire schemas.
pub fn request_schema() -> Value {
    let mut schema = crate::schemas::generated::<Request>();
    schema["properties"]["operation"] = serde_json::json!({"const":"turn"});
    schema
}
pub fn configuration_schema() -> Value { crate::schemas::generated::<Config>() }
pub fn product_schema() -> Value { crate::schemas::generated::<Product>() }

/// Public display text only. These updates are not conversation entries,
/// provider continuation, completed answers, or permission to execute tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextChannel { Answer, ReasoningSummary }

/// Provider-declared assistant message phase, not inferred from its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextPhase { Commentary, FinalAnswer }

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextDelta {
    pub channel: TextChannel,
    /// Absent when the provider does not declare a message phase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<TextPhase>,
    #[schemars(range(max = 9999))]
    pub output_index: u64,
    /// content_index for answers; summary_index for public reasoning summaries.
    #[schemars(range(max = 9999))]
    pub part_index: u64,
    #[schemars(length(min = 1))]
    pub text: String,
}
impl Validate for TextDelta {
    fn validate(&self) -> Result<(), Invalid> {
        if self.text.is_empty() || self.output_index >= 10000 || self.part_index >= 10000 {
            return Err(Invalid("invalid text delta"));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub enum DeltaType { #[serde(rename = "text_delta")] TextDelta }
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeltaData {
    #[serde(rename = "type")]
    pub kind: DeltaType,
    /// Starts at one and increases for every delivered update in this turn.
    #[schemars(range(min = 1))]
    pub sequence: u64,
    pub timestamp_ms: i64,
    pub delta: TextDelta,
}
impl Validate for DeltaData {
    fn validate(&self) -> Result<(), Invalid> {
        if self.sequence == 0 { return Err(Invalid("invalid delta sequence")); }
        self.delta.validate()
    }
}
/// Stream mode delivers zero or more deltas, followed by the unchanged terminal
/// product when deliverable. Only that product AND exit status establish success.
/// Deltas remain provisional on failure, cancellation, or missing final product.
/// ReasoningSummary must never be projected into later conversation.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged, bound(deserialize = "R: Deserialize<'de>"))]
pub enum StreamData<R = Value> { Delta(DeltaData), Final(Evidence<R>) }
impl<R: Serialize> Validate for StreamData<R> {
    fn validate(&self) -> Result<(), Invalid> {
        match self { Self::Delta(delta) => delta.validate(), Self::Final(evidence) => evidence.validate() }
    }
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent, bound(deserialize = "R: Deserialize<'de>"))]
pub struct StreamFrame<R = Value>(pub crate::component::Product<StreamData<R>>);
impl<R: Serialize> Validate for StreamFrame<R> {
    fn validate(&self) -> Result<(), Invalid> { self.0.validate() }
}
pub fn stream_schema() -> Value { crate::schemas::generated::<StreamFrame>() }

/// Effective public settings at the provider dispatch attempt. No prompt or credentials.
#[derive(Debug,Clone,serde::Serialize,serde::Deserialize)]
pub struct Dispatch {
 #[serde(default, skip_serializing_if = "Option::is_none")]
 pub invocation: Option<usize>,
 #[serde(default, skip_serializing_if = "Option::is_none")]
 pub body_parts: Option<RequestBodyParts>,
 pub attempt:usize,
 pub model:String,
 pub reasoning_effort:Option<String>,
 pub output_format:Option<String>,
 pub request_bytes:usize,
}

/// Native request value sizes. Legacy records can still be displayed by the CLI.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum RequestBodyParts {
    Fields {
        fields: std::collections::BTreeMap<String,usize>,
        object_syntax_bytes: usize,
    },
    Legacy {
        initial_bytes: usize,
        run_bytes: usize,
        settings_framing_bytes: usize,
        #[serde(default,skip_serializing_if="Option::is_none")]
        prepared_run_bytes: Option<usize>,
    }
}

/// Strip provider-private ciphertext from observational copies. The native
/// continuation passed directly to the live Run retains its original bytes.
pub fn omit_replay_payloads(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(omit_replay_payloads),
        Value::Object(fields) => {
            if fields.get("type").and_then(Value::as_str)
                .is_some_and(|kind| kind.split('.').any(|part| part == "encrypted_content"))
            {
                fields.retain(|key, _| matches!(key.as_str(), "type" | "item_id" | "output_index" | "sequence_number"));
            }
            fields.remove("encrypted_content");
            for field in fields.values_mut() { omit_replay_payloads(field); }
        }
        _ => {}
    }
}

pub fn readable_provider_data(value: &Value) -> Value {
    let mut result = value.clone();
    omit_replay_payloads(&mut result);
    result
}

#[cfg(test)]
mod readable_projection {
    use super::*;
    #[test]
    fn trim_only_at_the_last_live_checkpoint_and_preserve_order() {
        let mut replay = serde_json::json!({"provider":"openai_responses","version":1,"output":[
            {"type":"compaction","id":"cp_1","encrypted_content":"first"},
            {"type":"reasoning","encrypted_content":"opaque"},
            {"type":"compaction","id":"cp_2","encrypted_content":"second"},
            {"type":"configuration_update","reasoning":{"effort":"high"}},
            {"type":"function_call","call_id":"c1"}
        ]});
        let mut readable = readable_provider_data(&replay);
        assert!(!trim_before_compaction(&mut readable));
        let suffix = replay["output"].as_array().unwrap()[2..].to_vec();
        assert!(trim_before_compaction(&mut replay));
        assert_eq!(replay["output"], serde_json::json!(suffix));
        assert!(trim_before_compaction(&mut replay));
        assert_eq!(replay["output"], serde_json::json!(suffix));
        assert!(!trim_before_compaction(&mut effort_update(&Effort::Low)));
    }

    #[test]
    fn compaction_is_live_only_and_does_not_change_future_run_settings() {
        let native = serde_json::json!({"provider":"openai_responses","version":1,"output":[
            {"type":"compaction","id":"cp_1","encrypted_content":"opaque-checkpoint"},
            {"type":"configuration_update","reasoning":{"effort":"high"}},
            {"type":"message","content":[]}
        ]});
        let mut evidence = serde_json::json!({"result":{"turn":{"continuation":native},
            "provider_events":[{"type":"response.output_item.done","item":native["output"][0]}],
            "provider_response":native}});
        readable_product(&mut evidence);
        assert!(!evidence.to_string().contains("opaque-checkpoint"));
        assert_eq!(native["output"][0]["encrypted_content"], "opaque-checkpoint");
        assert_eq!(historical_continuation(&native)["output"], serde_json::json!([native["output"][2]]));
    }

    #[test]
    fn native_and_readable_views_are_independent() {
        let native = serde_json::json!({"output":[{"type":"reasoning","encrypted_content":"opaque","summary":["visible"]}],
            "events":[{"type":"response.reasoning.encrypted_content.delta","delta":"opaque","output_index":1}]});
        let readable = readable_provider_data(&native);
        assert!(!readable.to_string().contains("opaque"));
        assert_eq!(native["output"][0]["encrypted_content"], "opaque");
        assert_eq!(readable["output"][0]["summary"][0], "visible");
        assert_eq!(readable["events"][0]["output_index"], 1);
    }
}

/// Across Runs only readable public output items can be submitted again.
/// Reasoning and compaction ciphertext is ephemeral. Configuration changes
/// apply to the live Run only.
pub fn historical_continuation(value: &Value) -> Value {
    let mut result = readable_provider_data(value);
    if result["provider"] == "openai_responses" {
        if let Some(output) = result.get_mut("output").and_then(Value::as_array_mut) {
            output.retain(|item| !matches!(item["type"].as_str(),
                Some("reasoning" | "compaction" | "configuration_update")));
        }
    }
    result
}

/// Drop only the prefix preceding the newest live Responses checkpoint.
/// The caller owns the live input projection. Historical evidence is untouched.
pub fn trim_before_compaction(replay: &mut Value) -> bool {
    if replay["provider"] != "openai_responses" || replay["version"] != 1 {
        return false;
    }
    let Some(output) = replay.get_mut("output").and_then(Value::as_array_mut) else {
        return false;
    };
    let Some(index) = output.iter().rposition(|item| item["type"] == "compaction"
        && item["encrypted_content"].as_str().is_some_and(|s| !s.is_empty()))
    else { return false; };
    output.drain(..index);
    true
}

/// Borrow the original ordered calls in a recorded, readable Turn. No replay.
pub fn recorded_call_items(value:&Value)->Option<impl Iterator<Item=&Value>> {
    Some(value.get("output")?.as_array()?.iter().filter(|item|item["type"]=="function_call"))
}

/// A provider product also carries decoded model tool arguments. Those are
/// application data. Project only the fields supplied by the provider transport.
pub fn readable_product(product: &mut Value) {
    for pointer in ["/result/turn/continuation", "/result/provider_response",
        "/result/provider_events", "/result/provider_error"] {
        if let Some(value) = product.pointer_mut(pointer) { omit_replay_payloads(value); }
    }
}
/// The provider representation used for dispatch and byte accounting.
pub fn provider_result(id: &str, output: &Value) -> Value {
    serde_json::json!({"type":"function_call_output","call_id":id,"output":output.to_string()})
}

pub fn provider_tools(tools: &[ToolDefinition]) -> Value {
    use schemars::{Schema, transform::{RecursiveTransform, Transform}};

    let functions = tools.iter().map(|tool| {
        let mut function = serde_json::json!({
            "type": "function", "name": tool.name, "description": tool.description,
            "parameters": tool.parameters, "strict": false
        });
        // Only edit the provider copy. Visit schemas, never property names,
        // examples, defaults or literal values inside const/enum.
        if let Ok(parameters) = <&mut Schema>::try_from(&mut function["parameters"]) {
            if parameters.get("$schema").and_then(Value::as_str)
                == Some("https://json-schema.org/draft/2020-12/schema")
            {
                parameters.remove("$schema");
                parameters.remove("title");
            }
            RecursiveTransform(|node: &mut Schema| {
                node.remove("x-mrc-sensitive");
                node.remove("x-mrc-runtime-constraints");
            }).transform(parameters);
        }
        function
    }).collect::<Vec<_>>();
    serde_json::json!([{"type":"namespace","name":"mrc","description":"Caller-supplied function tools.","tools":functions}])
}
