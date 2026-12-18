//! Turn-owned input definitions: schema projection, omission defaults and validation.
//! Protocol supplies wire envelopes only. Serde conversion follows validation.
use crate::contract::Failure;
use serde_json::{Value, json};

pub const MAX_INPUT_BYTES: u64 = 16_777_216;
pub const MAX_OUTPUT_BYTES: u64 = 16_777_216;
/// Cumulative JSON-encoded text bytes (excluding repeated frame envelopes), separate from the terminal product budget.
pub const MAX_STREAM_BYTES: usize = 16_777_216;
pub const MAX_DELTA_TEXT_BYTES: usize = 8192;
pub const REQUEST_TIMEOUT_SECONDS: u64 = 0;
pub const REPLAY_PROVIDER: &str = "openai_responses";
pub const WIRE_VERSION: u8 = 1;

pub struct Field {
    pub name: &'static str,
    pub rule: Rule,
    pub omission: Omission,
}
pub enum Omission {
    Required,
    Default(Value),
    Absent,
}
pub struct Rule {
    shape: Shape,
    description: &'static str,
    sensitive: bool,
    constraints: Vec<Constraint>,
    error: &'static str,
}
enum Shape {
    CredentialSource,
    Outputs,
    Any,
    Boolean,
    String { min: usize },
    Integer { min: u64, max: u64 },
    Const(Value),
    Enum(Vec<&'static str>),
    Object { fields: Vec<Field>, extra: bool },
    Array { item: Box<Rule>, min: usize },
    Alternatives(Vec<Rule>),
}
pub enum Constraint {
    ToolName,
    NoControls,
    FutureUnixSeconds,
    UniqueToolNames,
    ReplayOutput,
    /// Adapter-owned checks, e.g. host Unix path representation. No effects.
    Owned {
        metadata: Value,
        check: fn(&Value) -> bool,
        error: &'static str,
    },
}
impl Constraint {
    fn metadata(&self) -> Value {
        match self {
            Self::ToolName => {
                json!({"id":"tool-name","description":"Nonempty ASCII alphanumeric or underscore name.","pattern":"^[A-Za-z0-9_]+$"})
            }
            Self::NoControls => {
                json!({"id":"no-control-characters","description":"No Unicode control characters."})
            }
            Self::FutureUnixSeconds => {
                json!({"id":"future-unix-seconds","description":"Must be strictly later than the execution host's current Unix time; rechecked before provider use."})
            }
            Self::UniqueToolNames => {
                json!({"id":"unique-tool-names","description":"Tool names must be unique within this request."})
            }
            Self::ReplayOutput => {
                json!({"id":"provider-replay-output","description":"Validated by Turn's Responses normalizer, not a caller formatter. Only message, function_call, reasoning, compaction and configuration_update items. Compaction requires nonempty encrypted_content. A configuration update carries reasoning.effort or text.format or both, either alone in prepared input or immediately after compaction. Messages require role assistant, status completed and content array of output_text/text or refusal/refusal strings. Function calls require status completed, nonempty unique call_id, nonempty name, arguments containing serialized JSON object, optional namespace exactly mrc, and async absent/null/false. Reasoning fields and all extra provider fields are preserved verbatim. Completed empty output is a valid provider result. Unknown item/content types or malformed/incomplete output are rejected."})
            }
            Self::Owned { metadata, .. } => metadata.clone(),
        }
    }
    fn check(&self, value: &Value) -> bool {
        match self {
            Self::ToolName => value.as_str().is_some_and(valid_tool_name),
            Self::NoControls => value.as_str().is_some_and(valid_token_characters),
            Self::FutureUnixSeconds => value.as_u64().is_some_and(valid_expiry),
            Self::UniqueToolNames => {
                let mut names = std::collections::HashSet::new();
                value
                    .as_array()
                    .is_some_and(|items| items.iter().all(|t| names.insert(t["name"].as_str())))
            }
            Self::ReplayOutput => {
                crate::stream::valid_replay_output(value)
            }
            Self::Owned { check, .. } => check(value),
        }
    }
    fn error(&self, fallback: &'static str) -> &'static str {
        match self {
            Self::Owned { error, .. } => error,
            _ => fallback,
        }
    }
}
use mrc_wire_provider::turn::valid_tool_name;
fn valid_token_characters(s: &str) -> bool {
    !s.chars().any(char::is_control)
}
pub(crate) fn valid_expiry(seconds: u64) -> bool {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .is_ok_and(|now| seconds > now.as_secs())
}
impl Field {
    pub fn required(name: &'static str, rule: Rule) -> Self {
        Self {
            name,
            rule,
            omission: Omission::Required,
        }
    }
    pub fn defaulted(name: &'static str, rule: Rule, value: Value) -> Self {
        Self {
            name,
            rule,
            omission: Omission::Default(value),
        }
    }
    pub fn optional(name: &'static str, rule: Rule) -> Self {
        Self {
            name,
            rule,
            omission: Omission::Absent,
        }
    }
}
impl Rule {
    fn new(shape: Shape, description: &'static str, sensitive: bool) -> Self {
        Self {
            shape,
            description,
            sensitive,
            constraints: vec![],
            error: "input_invalid",
        }
    }
    pub fn outputs()->Self {Self::new(Shape::Outputs,"Selected live outputs.",false)}
    pub fn credential_source()->Self {Self::new(Shape::CredentialSource,"Optional exact Auth renewal route on the Turn host.",true)}
    pub fn any(description: &'static str, sensitive: bool) -> Self {
        Self::new(Shape::Any, description, sensitive)
    }

    fn boolean(description: &'static str) -> Self {
        Self::new(Shape::Boolean, description, false)
    }

    pub fn string(min: usize, description: &'static str, sensitive: bool) -> Self {
        Self::new(Shape::String { min }, description, sensitive)
    }
    pub fn integer(min: u64, max: u64, description: &'static str, sensitive: bool) -> Self {
        Self::new(Shape::Integer { min, max }, description, sensitive)
    }
    pub fn constant(value: Value, description: &'static str) -> Self {
        Self::new(Shape::Const(value), description, false)
    }
    pub(crate) fn enumeration(values: Vec<&'static str>, description: &'static str) -> Self {
        Self::new(Shape::Enum(values), description, false)
    }
    pub fn object(
        fields: Vec<Field>,
        extra: bool,
        description: &'static str,
        sensitive: bool,
    ) -> Self {
        Self::new(Shape::Object { fields, extra }, description, sensitive)
    }
    pub(crate) fn array(
        item: Rule,
        min: usize,
        description: &'static str,
        sensitive: bool,
    ) -> Self {
        Self::new(
            Shape::Array {
                item: Box::new(item),
                min,
            },
            description,
            sensitive,
        )
    }

    pub(crate) fn alternatives(rules: Vec<Rule>, description: &'static str) -> Self {
        Self::new(Shape::Alternatives(rules), description, false)
    }
    pub fn constrained(mut self, c: Constraint) -> Self {
        self.constraints.push(c);
        self
    }
    pub fn error(mut self, error: &'static str) -> Self {
        self.error = error;
        self
    }

    /// Validate structure and semantic constraints, inserting only declared defaults.
    pub fn validate(&self, value: &mut Value) -> Result<(), Failure> {
        let bad = || Failure::new(self.error);
        match &self.shape {
            Shape::CredentialSource => {
                use protocol::validation::Validate;
                let source: mrc_wire_provider::auth::CredentialSource = serde_json::from_value(value.clone()).map_err(|_| bad())?;
                source.validate().map_err(|_| bad())?;
            }
            Shape::Outputs => {if !protocol::output::valid_value(value){return Err(Failure::new("input_invalid"));}},
            Shape::Any => {}
            Shape::Boolean => { if !value.is_boolean() { return Err(bad()); } }

            Shape::String { .. } => {
                let s = value.as_str().ok_or_else(bad)?;
                return self.validate_string(s);
            }
            Shape::Integer { .. } => {
                let n = value.as_u64().ok_or_else(bad)?;
                return self.validate_integer(n);
            }
            Shape::Const(expected) => {
                if value != expected {
                    return Err(bad());
                }
            }
            Shape::Enum(choices) => {
                if !value.as_str().is_some_and(|s| choices.contains(&s)) {
                    return Err(bad());
                }
            }
            Shape::Object { fields, extra } => {
                let object = value.as_object_mut().ok_or_else(bad)?;
                if !extra
                    && object
                        .keys()
                        .any(|key| !fields.iter().any(|f| f.name == key))
                {
                    return Err(bad());
                }
                for field in fields {
                    if !object.contains_key(field.name) {
                        match &field.omission {
                            Omission::Required => return Err(bad()),
                            Omission::Default(v) => {
                                object.insert(field.name.into(), v.clone());
                            }
                            Omission::Absent => continue,
                        }
                    }
                    field
                        .rule
                        .validate(object.get_mut(field.name).expect("field present"))?;
                }
            }
            Shape::Array { item, min } => {
                let items = value.as_array_mut().ok_or_else(bad)?;
                if items.len() < *min {
                    return Err(bad());
                }
                for v in items {
                    item.validate(v)?;
                }
            }
            Shape::Alternatives(variants) => {
                // Tagged entry alternatives do not have defaults, so validation is read-only here.
                if !variants.iter().any(|r| r.validate(value).is_ok()) {
                    return Err(bad());
                }
            }
        }
        for constraint in &self.constraints {
            if !constraint.check(value) {
                return Err(Failure::new(constraint.error(self.error)));
            }
        }
        Ok(())
    }
    fn validate_string(&self, s: &str) -> Result<(), Failure> {
        let Shape::String { min } = self.shape else {
            panic!("string definition required")
        };
        if s.chars().count() < min {
            return Err(Failure::new(self.error));
        }
        for constraint in &self.constraints {
            let valid = match constraint {
                Constraint::NoControls => valid_token_characters(s),
                Constraint::ToolName => valid_tool_name(s),
                _ => constraint.check(&json!(s)),
            };
            if !valid {
                return Err(Failure::new(constraint.error(self.error)));
            }
        }
        Ok(())
    }
    fn validate_integer(&self, n: u64) -> Result<(), Failure> {
        let Shape::Integer { min, max } = self.shape else {
            panic!("integer definition required")
        };
        if !(min..=max).contains(&n) {
            return Err(Failure::new(self.error));
        }
        for constraint in &self.constraints {
            if !constraint.check(&json!(n)) {
                return Err(Failure::new(constraint.error(self.error)));
            }
        }
        Ok(())
    }
    pub fn schema(&self) -> Value {
        let mut schema = match &self.shape {
            Shape::CredentialSource => protocol::schemas::generated::<mrc_wire_provider::auth::CredentialSource>(),
            Shape::Outputs => protocol::output::targets_schema(),
            Shape::Any => json!({}),

            Shape::String { min } => json!({"type":"string","minLength":min}),
            Shape::Boolean => json!({"type":"boolean"}),
            Shape::Integer { min, max } => json!({"type":"integer","minimum":min,"maximum":max}),
            Shape::Const(value) => {
                json!({"const":value,"type": if value.is_string() { "string" } else { "integer" }})
            }
            Shape::Enum(values) => json!({"type":"string","enum":values}),
            Shape::Object { fields, extra } => {
                let mut properties = serde_json::Map::new();
                let mut required = vec![];
                for f in fields {
                    let mut property = f.rule.schema();
                    match &f.omission {
                        Omission::Required => required.push(f.name),
                        Omission::Default(v) => {
                            assert!(
                                !f.rule.sensitive || v.is_null(),
                                "no sensitive concrete defaults"
                            );
                            property["default"] = v.clone();
                        }
                        Omission::Absent => {}
                    }
                    properties.insert(f.name.into(), property);
                }
                json!({"type":"object","properties":properties,"required":required,"additionalProperties":extra})
            }
            Shape::Array { item, min } => {
                json!({"type":"array","items":item.schema(),"minItems":min})
            }
            Shape::Alternatives(rules) => {
                json!({"oneOf":rules.iter().map(|rule| rule.schema()).collect::<Vec<_>>()})
            }
        };
        schema["description"] = json!(self.description);
        schema["x-mrc-sensitive"] = json!(self.sensitive);
        if !self.constraints.is_empty() {
            schema["x-mrc-runtime-constraints"] = json!(
                self.constraints
                    .iter()
                    .map(Constraint::metadata)
                    .collect::<Vec<_>>()
            );
        }
        schema
    }
}

fn version() -> Rule {
    Rule::constant(
        json!(WIRE_VERSION),
        "Wire version 1; required, no inferred version.",
    )
}
pub fn timeout() -> Rule {
    Rule::integer(
        0,
        3600,
        "Provider request deadline in seconds; zero or omission means no duration limit.",
        false,
    )
}
pub fn credentials() -> Rule {
    Rule::object(vec![
        Field::required("access_token", Rule::string(1, "Transient bearer credential; only an explicit credential_source permits reacquisition. Never emitted.", true).constrained(Constraint::NoControls).error("credentials_invalid")),
        Field::required("expires_at", Rule::integer(0, u64::MAX, "Initial expiry in Unix seconds, rechecked before every dispatch; no implicit renewal route.", true).constrained(Constraint::FutureUnixSeconds).error("credentials_invalid")),
    ], false, "Required sensitive credential material supplied privately in JSON by the caller; no credential files, environment or executable lookup.", true)
}
/// Validate core-owned credentials without copying a secret into a JSON value.
pub(crate) fn validate_credentials(token: &str, expiry: u64) -> Result<(), Failure> {
    let Rule {
        shape: Shape::Object { fields, .. },
        ..
    } = credentials()
    else {
        unreachable!()
    };
    fields[0].rule.validate_string(token)?;
    fields[1].rule.validate_integer(expiry)
}
pub fn settings() -> Rule {
    Rule::object(
        vec![
            Field::required(
                "model",
                Rule::string(
                    1,
                    "Provider model identifier; no default or model capability probe.",
                    false,
                ),
            ),
            Field::required("instructions", Rule::string(0,
                "Authoritative behavioral instructions; explicitly empty is allowed. No default.", true)),
            Field::required("reasoning_effort", Rule::enumeration(
                vec!["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"],
                "Explicit reasoning effort; model support is determined by the provider. No default.")),
            Field::required("reasoning_summary", Rule::enumeration(
                vec!["none", "concise", "detailed"],
                "Explicit reasoning summary choice; none sends provider summary:null. No default.")),
            Field::required("reasoning_context", Rule::enumeration(vec!["current_turn", "all_turns"],
                "Explicit prior-reasoning rendering choice; no auto or default.")),
            Field::optional("reasoning_mode", Rule::enumeration(vec!["standard", "pro"],
                "Omission does not send reasoning.mode. Model-specific support is determined by the provider.")),
            Field::optional("text_verbosity", Rule::enumeration(vec!["low", "medium", "high"],
                "Omission does not send text.verbosity; accepts provider default.")),
            Field::optional("output_format", output_format()),
            Field::optional("tool_choice", tool_choice()),
            Field::optional("parallel_tool_calls", Rule::boolean(
                "Allow multiple tool calls per provider response. Defaults to true; Run executes calls sequentially.")),
            Field::optional("max_output_tokens", Rule::integer(1, u64::MAX,
                "Positive model output-token limit, including reasoning tokens. Omission imposes no caller limit; distinct from serialized-response bytes.", false)),
        ],
        false,
        "Explicit provider model settings; provider-specific formatting stays in Turn.",
        false,
    )
}
fn output_format() -> Rule {
    Rule::alternatives(vec![
        Rule::object(vec![
            Field::required("type", Rule::constant(json!("text"), "Plain text answer.")),
        ], false, "Native plain text answer format.", false),
        Rule::object(vec![
            Field::required("type", Rule::constant(json!("json_schema"), "JSON Schema answer.")),
            Field::required("name", Rule::string(0, "Caller-supplied schema name; provider validates capabilities.", false)),
            Field::required("schema", Rule::any("Caller-supplied JSON Schema, forwarded unchanged; provider validates schema support.", true)),
            Field::required("strict", Rule::alternatives(vec![
                Rule::constant(json!(true), "Strict schema adherence."),
                Rule::constant(json!(false), "Non-strict schema adherence."),
            ], "Explicit provider strictness selection.")),
        ], false, "Native JSON Schema answer format.", false),
    ], "Omission accepts provider default; native answer formatting is separate from conversation content.")
}
fn tool_choice() -> Rule {
    let name = || Rule::string(1, "Name of a function in input.tools.", false)
        .constrained(Constraint::ToolName);
    Rule::alternatives(vec![
        Rule::enumeration(vec!["auto", "none", "required"], "Provider tool selection mode."),
        Rule::object(vec![Field::required("function", name())], false,
            "Force a specific supplied function.", false),
        Rule::object(vec![Field::required("allowed", Rule::object(vec![
            Field::required("mode", Rule::enumeration(vec!["auto", "required"], "Allowed-subset selection mode.")),
            Field::required("tools", Rule::array(name(), 1, "Nonempty unique subset of input.tools names.", false)),
        ], false, "Restrict selection to supplied function names.", false))], false,
            "Allowed function subset.", false),
    ], "Omission does not send tool_choice; accepts provider default. Named selections must reference input.tools.")
}
pub fn replay() -> Rule {
    Rule::object(vec![
        Field::required("version", version().error("continuation_version_or_provider_invalid")),
        Field::required("provider", Rule::constant(json!(REPLAY_PROVIDER), "Provider-owned continuation identity; no alternative provider.").error("continuation_version_or_provider_invalid")),
        Field::required("output", Rule::array(Rule::any("Opaque provider output item; preserve all fields, including encrypted reasoning/replay data. Not credentials.", true), 0, "Complete ordered provider output replayed verbatim into the subsequent request. Never reconstruct from visible text or calls.", true).constrained(Constraint::ReplayOutput).error("continuation_output_invalid")),
    ], false, "Versioned serializable continuation. Caller returns it unchanged with later prepared context; no context storage in Turn.", true)
}
pub(crate) fn context() -> Rule {
    let message = Rule::object(
        vec![
            Field::required(
                "role",
                Rule::enumeration(
                    vec!["user", "assistant", "developer"],
                    "Prepared message role; no system/tool role or multimodal content.",
                ),
            ),
            Field::required(
                "content",
                Rule::string(
                    0,
                    "Prepared message text; empty text is accepted, no context building.",
                    true,
                ),
            ),
        ],
        false,
        "Prepared text message.",
        false,
    );
    let entries = vec![
        Rule::object(
            vec![
                Field::required(
                    "type",
                    Rule::constant(json!("message"), "Message entry tag."),
                ),
                Field::required("message", message),
            ],
            false,
            "Prepared message entry.",
            false,
        ),
        Rule::object(
            vec![
                Field::required(
                    "type",
                    Rule::constant(json!("continuation"), "Continuation entry tag."),
                ),
                Field::required("continuation", replay()),
            ],
            false,
            "Replay from an earlier completed Turn.",
            false,
        ),
        Rule::object(
            vec![
                Field::required(
                    "type",
                    Rule::constant(json!("tool_result"), "Tool-result entry tag."),
                ),
                Field::required(
                    "id",
                    Rule::string(
                        1,
                        "Original provider call ID; caller chooses sequencing.",
                        true,
                    ),
                ),
                Field::required(
                    "output",
                    Rule::any(
                        "Any JSON value, including null; serialized as function_call_output by Turn. Tools are not executed here.",
                        true,
                    ),
                ),
            ],
            false,
            "Caller-supplied tool result.",
            false,
        ),
    ];
    Rule::array(
        Rule::alternatives(
            entries,
            "Exactly one tagged context entry; no extra envelope fields.",
        ),
        1,
        "Required nonempty ordered prepared conversation; no inferred prior messages.",
        true,
    )
}
pub(crate) fn tools() -> Rule {
    let definition = Rule::object(vec![
        Field::required("name", Rule::string(1, "Caller-supplied function name; no executable selection.", false).constrained(Constraint::ToolName).error("tool_definition_invalid")),
        Field::required("description", Rule::string(1, "Nonempty caller-supplied function description.", true).error("tool_definition_invalid")),
        Field::required("parameters", Rule::object(vec![Field::required("type", Rule::constant(json!("object"), "Parameter schema must declare object.").error("tool_definition_invalid"))], true, "Caller-supplied JSON object schema; other schema keywords are passed through, not interpreted locally.", true).error("tool_definition_invalid")),
    ], false, "Caller-supplied definition; formatted in mrc namespace with strict:false. Multiple calls per response follow settings.parallel_tool_calls. Never discovered or executed by Turn.", false);
    Rule::array(
        definition,
        0,
        "Definitions supplied for this request only; omission disables tool advertisement with [].",
        false,
    )
    .constrained(Constraint::UniqueToolNames)
    .error("tool_definition_invalid")
}
#[cfg(test)]
mod tests {
    use super::*;
    fn prepared() -> Value {
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"turn","config":{"credentials":{"access_token":"fixture","expires_at":u64::MAX},"settings":{"model":"fixture","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"}},"input":{"context":[{"type":"message","message":{"role":"user","content":""}}]}})
    }
    #[test]
    fn definition_defaults_and_core_validation_agree() {
        let mut value = prepared();
        crate::input::definition().validate(&mut value).unwrap();
        assert_eq!(value["input"]["tools"], json!([]));
        assert_eq!(value["config"]["settings"]["instructions"], "");
        assert_eq!(value["config"]["settings"]["reasoning_effort"], "low");
        let typed = crate::input::decode(&serde_json::to_vec(&prepared()).unwrap()).unwrap();
        assert!(typed.request.tools.is_empty());
        let schema = crate::input::definition().schema();
        assert_eq!(
            schema["properties"]["input"]["properties"]["tools"]["default"],
            json!([])
        );
        assert_eq!(
            schema["properties"]["config"]["properties"]["settings"]["properties"]["model"]["minLength"],
            1
        );
        assert!(
            schema["properties"]["config"]["properties"]["settings"]["properties"]["model"]
                .get("default")
                .is_none()
        );
        for bad in [json!(""), json!(null)] {
            let mut invalid = prepared();
            invalid["config"]["settings"]["model"] = bad;
            assert!(crate::input::definition().validate(&mut invalid).is_err());
        }
        let mut invalid = prepared();
        invalid["config"]["settings"]["reasoning_effort"] = json!("automatic");
        assert!(crate::input::decode(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }
    #[test]
    fn settings_require_explicit_choices_and_preserve_optional_omission() {
        let mut valid = prepared();
        crate::input::definition().validate(&mut valid).unwrap();
        let settings = &valid["config"]["settings"];
        for name in ["reasoning_mode", "text_verbosity", "tool_choice", "max_output_tokens"] {
            assert!(settings.get(name).is_none());
        }
        let typed = crate::input::decode(&serde_json::to_vec(&valid).unwrap()).unwrap();
        let mut expected = settings.clone();
        expected["parallel_tool_calls"] = json!(true);
        assert_eq!(serde_json::to_value(typed.request.settings).unwrap(), expected);
        for name in ["model", "instructions", "reasoning_effort", "reasoning_summary", "reasoning_context"] {
            for remove in [true, false] {
                let mut invalid = prepared();
                let settings = invalid["config"]["settings"].as_object_mut().unwrap();
                if remove { settings.remove(name); } else { settings.insert(name.into(), Value::Null); }
                assert!(crate::input::decode(&serde_json::to_vec(&invalid).unwrap()).is_err(), "{name}");
            }
        }
        for (name, bad) in [
            ("reasoning_effort", json!("automatic")),
            ("reasoning_summary", json!("disabled")),
            ("reasoning_summary", json!("auto")),
            ("reasoning_context", json!("auto")),
            ("reasoning_mode", json!("auto")),
            ("text_verbosity", json!("auto")),
            ("tool_choice", json!("sometimes")),
            ("max_output_tokens", json!(0)),
            ("max_output_tokens", json!(-1)),
            ("max_output_tokens", json!(1.5)),
            ("effort", json!("low")),
            ("store", json!(true)),
            ("stream", json!(false)),
            ("parallel_tool_calls", json!("true")),
            ("truncation", json!("auto")),
            ("background", json!(true)),
        ] {
            let mut invalid = prepared();
            invalid["config"]["settings"][name] = bad;
            assert!(crate::input::decode(&serde_json::to_vec(&invalid).unwrap()).is_err(), "{name}");
        }
        for name in ["reasoning_mode", "text_verbosity", "tool_choice", "max_output_tokens"] {
            let mut invalid = prepared();
            invalid["config"]["settings"][name] = Value::Null;
            assert!(crate::input::decode(&serde_json::to_vec(&invalid).unwrap()).is_err());
        }
        for summary in ["none", "concise", "detailed"] {
            for verbosity in ["low", "medium", "high"] {
                for choice in ["auto", "none", "required"] {
                    let mut value = prepared();
                    value["config"]["settings"]["reasoning_summary"] = json!(summary);
                    value["config"]["settings"]["text_verbosity"] = json!(verbosity);
                    value["config"]["settings"]["tool_choice"] = json!(choice);
                    value["config"]["settings"]["max_output_tokens"] = json!(1234);
                    let typed = crate::input::decode(&serde_json::to_vec(&value).unwrap()).unwrap();
                    let mut expected = value["config"]["settings"].clone();
                    expected["parallel_tool_calls"] = json!(true);
                    assert_eq!(serde_json::to_value(typed.request.settings).unwrap(), expected);
                }
            }
        }
        let schema = super::settings().schema();
        assert_eq!(schema["required"], json!(["model", "instructions", "reasoning_effort", "reasoning_summary", "reasoning_context"]));
        for property in schema["properties"].as_object().unwrap().values() {
            assert!(property.get("default").is_none());
        }
    }
    #[test]
    fn tools_and_replay_share_their_actual_domain_constraints() {
        let tool = json!({"name":"probe_1","description":"description","parameters":{"type":"object","properties":{}}});
        let mut value = prepared();
        value["input"]["tools"] = json!([tool]);
        crate::input::definition().validate(&mut value).unwrap();
        crate::input::decode(&serde_json::to_vec(&value).unwrap()).unwrap();
        for bad in [
            json!([tool, tool]),
            json!([{"name":"bad-name","description":"description","parameters":{"type":"object"}}]),
            json!([{"name":"ok","description":"description","parameters":{"type":"string"}}]),
        ] {
            value["input"]["tools"] = bad;
            assert_eq!(
                crate::input::definition()
                    .validate(&mut value)
                    .unwrap_err()
                    .code,
                "tool_definition_invalid"
            );
            assert!(crate::input::decode(&serde_json::to_vec(&value).unwrap()).is_err());
        }
        let mut continuation = json!({"version":1,"provider":"openai_responses","output":[{"type":"reasoning","encrypted_content":"opaque-fixture"},{"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"answer"}]}]});
        replay().validate(&mut continuation).unwrap();
        let typed: crate::Replay = serde_json::from_value(continuation.clone()).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), continuation);
        continuation["output"][1]["status"] = json!("in_progress");
        assert!(replay().validate(&mut continuation).is_err());
        assert!(serde_json::from_value::<crate::Replay>(continuation).is_err());
        assert_eq!(
            replay().schema()["properties"]["output"]["x-mrc-runtime-constraints"][0]["id"],
            "provider-replay-output"
        );
    }
    #[test]
    fn credential_definitions_and_owned_validator_agree_without_secret_defaults() {
        for (token, expires, valid) in [
            ("fixture", u64::MAX, true),
            ("", u64::MAX, false),
            ("fixture\n", u64::MAX, false),
            ("fixture", 0, false),
        ] {
            let mut value = json!({"access_token":token,"expires_at":expires});
            assert_eq!(credentials().validate(&mut value).is_ok(), valid);
            assert_eq!(
                serde_json::from_value::<crate::credentials::Credentials>(value).is_ok(),
                valid
            );
        }
        let schema = credentials().schema();
        for name in ["access_token", "expires_at"] {
            assert_eq!(schema["properties"][name]["x-mrc-sensitive"], true);
            assert!(schema["properties"][name].get("default").is_none());
        }
    }
}
