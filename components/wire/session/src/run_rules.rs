//! Run-owned input definitions. Projection, omission defaults and validation share rules.
//! Prepared provider data and artifact semantics remain endpoint-owned.
use super::Rejected as Failure;

use serde_json::{Value, json};
use std::path::Path;

pub const INPUT_LIMIT: usize = 16_777_216;
pub const OUTPUT_LIMIT: usize = 33_554_431;

// Each variant owns both its projection and its enforcement. No filesystem probes.
enum Rule {
    HistoryWindow,
    ToolTargets,
    Mailbox,
    SubmissionOrigin,
    Actor,
    Outputs,
    Any,
    ToolConfigs,
    Workdir,
    Runtime,
    Discovery,
    Ssh,
    Text(bool),
    Integer(u64, u64),
    Exact(Value),
    Choices(Vec<&'static str>),
    Object(Vec<Field>),
    Array(Box<Rule>),
    Nullable(Box<Rule>),
    Alternatives(Vec<Rule>),
    TraceId,
    RequestId,
    AbsolutePath,
    Identifier,
    AuthAccountId,
    Boolean,
}
struct Field {
    name: &'static str,
    description: &'static str,
    sensitive: bool,
    rule: Rule,
    presence: Presence,
}
enum Presence {
    Required,
    Default(Value),
    Omitted,
}
impl Field {
    fn schema(&self) -> Value {
        let mut value = self.rule.schema();
        value["description"] = json!(self.description);
        value["x-mrc-sensitive"] = json!(self.sensitive);
        if let Presence::Default(default) = &self.presence {
            // Even null/empty sensitive defaults are not published.
            if !self.sensitive {
                value["default"] = default.clone();
            }
        }
        value
    }
}
impl Rule {
    fn schema(&self) -> Value {
        match self {
            Self::Mailbox => crate::schemas::generated::<super::super::mailbox::Binding>(),
            Self::SubmissionOrigin => crate::schemas::generated::<super::SubmissionOrigin>(),
            Self::Actor => crate::schemas::generated::<super::super::state::Actor>(),
            Self::Outputs => crate::output::targets_schema(),
            Self::TraceId => crate::correlation::schema(),
            Self::Boolean => json!({"type":"boolean"}),
            Self::AuthAccountId => crate::auth::account_schema(),
            Self::ToolTargets => crate::schemas::generated::<std::collections::BTreeMap<String,super::ToolAccess>>(),
            Self::HistoryWindow => crate::schemas::generated::<super::PreparedWindow>(),
            Self::Any => json!({}),
            Self::Ssh=>crate::schemas::generated::<super::super::ssh::Connection>(),
            Self::Discovery=>crate::schemas::generated::<super::super::invocation::Discovery>(),
            Self::Runtime=>crate::schemas::generated::<super::super::runtime_gate::Routes>(),
            Self::Workdir=>json!({"type":"string","minLength":1,"pattern":r"^/[^\u0000]*$"}),
            Self::ToolConfigs=>json!({"type":"object","additionalProperties":{"type":"object"}}),
            Self::Text(nonempty) => {
                let mut schema = json!({"type":"string"});
                if *nonempty {
                    schema["minLength"] = json!(1);
                }
                schema
            }
            Self::Integer(min, max) => json!({"type":"integer", "minimum":min, "maximum":max,
                "x-mrc-runtime-constraints":[{"id":"unsigned-integer-token", "description":"Encoded as an unsigned JSON integer token, not exponent or floating-point notation."}]}),
            Self::Exact(v) => {
                let mut schema = if v.is_boolean() {json!({"type":"boolean"})} else if let Some(n) = v.as_u64() {
                    Self::Integer(n, n).schema()
                } else {
                    Self::Text(false).schema()
                };
                schema["const"] = v.clone();
                schema
            }
            Self::Choices(values) => json!({"type":"string", "enum":values}),
            Self::Object(fields) => {
                let properties: serde_json::Map<String, Value> =
                    fields.iter().map(|f| (f.name.into(), f.schema())).collect();
                let required: Vec<_> = fields
                    .iter()
                    .filter(|f| matches!(f.presence, Presence::Required))
                    .map(|f| f.name)
                    .collect();
                json!({"type":"object", "properties":properties, "required":required, "additionalProperties":false, "x-mrc-runtime-constraints":[{"id":"unique-owned-properties", "description":"Duplicate owned object property names are rejected. Opaque JSON remains uninterpreted."}]})
            }
            Self::Array(rule) => json!({"type":"array", "items":rule.schema()}),
            Self::Nullable(rule) => json!({"anyOf":[rule.schema(), {"type":"null"}]}),
            Self::Alternatives(rules) => {
                json!({"oneOf":rules.iter().map(Self::schema).collect::<Vec<_>>()})
            }
            Self::AbsolutePath => json!({"type":"string","pattern":"^/[^\\u0000]*$"}),
            Self::Identifier => json!({"type":"string","minLength":1,"x-mrc-max-utf8-bytes":256,"pattern":"^[^\\u0000]*$"}),
            Self::RequestId => json!({"type":"string","minLength":1,"x-mrc-max-utf8-bytes":256}),
        }
    }
    fn normalize(&self, value: &mut Value) -> Result<(), Failure> {
        let valid = match self {
            Self::Mailbox => {
                let binding:super::super::mailbox::Binding=serde_json::from_value(value.clone()).map_err(|_|invalid())?;
                crate::validation::Validate::validate(&binding).map_err(|_|Failure::new("observation_invalid"))?;
                true
            },
            Self::SubmissionOrigin => serde_json::from_value::<super::SubmissionOrigin>(value.clone()).is_ok(),
            Self::Actor => serde_json::from_value::<super::super::state::Actor>(value.clone()).is_ok(),
            Self::Outputs => crate::output::valid_value(value),
            Self::Boolean => value.is_boolean(),
            Self::AuthAccountId => value.as_str().is_some_and(crate::auth::valid_account_id),
            Self::TraceId => value.as_str().is_some_and(|s|crate::TraceId::parse(s).is_ok()),
            Self::ToolTargets => serde_json::from_value::<std::collections::BTreeMap<String,super::ToolAccess>>(value.clone()).is_ok_and(|m|m.len()<=128 && m.keys().all(|s|super::super::runtime_gate::target(s))),
            Self::HistoryWindow => serde_json::from_value::<super::PreparedWindow>(value.clone()).is_ok_and(|w| w.binary.is_absolute() && !w.reader.is_empty() && w.stats.recent.items<=w.stats.recent.limit && w.stats.notes.items<=w.stats.notes.limit),
            Self::Any => true,
            Self::Ssh=>serde_json::from_value::<super::super::ssh::Connection>(value.clone()).is_ok_and(|s|crate::validation::Validate::validate(&s).is_ok()),
            Self::Discovery=>serde_json::from_value::<super::super::invocation::Discovery>(value.clone()).is_ok_and(|d| d.args.iter().chain(&d.invocation).all(|a|!a.contains('\0'))),
            Self::Runtime=>serde_json::from_value::<super::super::runtime_gate::Routes>(value.clone()).is_ok_and(|r|crate::validation::Validate::validate(&r).is_ok()),
            Self::Workdir=>value.as_str().is_some_and(|path|crate::interfaces::invocation::absolute(path).is_ok()),
            Self::ToolConfigs=>value.as_object().is_some_and(|m|m.values().all(|v|v.is_object() && v.get("runtime_gate").is_none())),
            Self::Text(nonempty) => value.as_str().is_some_and(|s| !*nonempty || !s.is_empty()),
            Self::Integer(min, max) => value.as_u64().is_some_and(|n| (*min..=*max).contains(&n)),
            Self::Exact(expected) => value == expected,
            Self::Choices(choices) => value.as_str().is_some_and(|s| choices.contains(&s)),
            Self::Array(rule) => {
                for item in value.as_array_mut().ok_or_else(invalid)? {
                    rule.normalize(item)?;
                }
                true
            }
            Self::Nullable(rule) => {
                if value.is_null() {
                    true
                } else {
                    return rule.normalize(value);
                }
            }
            Self::Object(fields) => {
                let object = value.as_object_mut().ok_or_else(invalid)?;
                if object.keys().any(|k| !fields.iter().any(|f| f.name == k)) {
                    return Err(invalid());
                }
                for field in fields {
                    if !object.contains_key(field.name) {
                        match &field.presence {
                            Presence::Required => return Err(invalid()),
                            Presence::Default(default) => {
                                object.insert(field.name.into(), default.clone());
                            }
                            Presence::Omitted => continue,
                        }
                    }
                    field.rule.normalize(object.get_mut(field.name).unwrap()).map_err(|f| {
                        if matches!(field.name,"error_socket"|"execute_error_socket")&&f.code=="observation_invalid" {Failure::new("error_socket_invalid")}else{f}
                    })?;
                }
                true
            }
            Self::Alternatives(rules) => {
                // These are tagged wire entries; select mechanically from the
                // same tag definitions rather than cloning sensitive outputs.
                for rule in rules {
                    if let Some(Self::Exact(tag)) = rule.property("type")
                        && value.get("type") == Some(tag)
                    {
                        return rule.normalize(value);
                    }
                }
                false
            }
            Self::AbsolutePath => value.as_str().is_some_and(|s|Path::new(s).is_absolute()&&!s.contains('\0')),
            Self::Identifier => value.as_str().is_some_and(|s|!s.is_empty()&&s.len()<=256&&!s.contains('\0')),
            Self::RequestId => value
                .as_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 256),
        };
        if valid { Ok(()) } else { Err(invalid()) }
    }
}
fn invalid() -> Failure {
    Failure::new("input_invalid")
}
fn required(name: &'static str, description: &'static str, sensitive: bool, rule: Rule) -> Field {
    Field {
        name,
        description,
        sensitive,
        rule,
        presence: Presence::Required,
    }
}
fn default(mut field: Field, value: Value) -> Field {
    field.presence = Presence::Default(value);
    field
}
fn omitted(mut field: Field) -> Field {
    field.presence = Presence::Omitted;
    field
}
fn text(name: &'static str, description: &'static str, sensitive: bool) -> Field {
    required(name, description, sensitive, Rule::Text(false))
}
fn nullable(rule: Rule) -> Rule {
    Rule::Nullable(Box::new(rule))
}
fn array(rule: Rule) -> Rule {
    Rule::Array(Box::new(rule))
}
fn object(fields: Vec<Field>) -> Rule {
    Rule::Object(fields)
}
fn endpoint() -> Rule {
    object(vec![
        omitted(required("ssh","Optional SSH placement; command and args are interpreted on the target host.",false,Rule::Ssh)),
        omitted(required("discovery","Explicit launcher discovery; target invocation is compared with advertised contract.",false,Rule::Discovery)),
        required(
            "command",
            "Explicit target executable. Local when ssh is omitted; otherwise launched remotely by shared invocation transport. No existence probe during validation.",
            false,
            Rule::Text(true),
        ),
        default(
            required(
                "args",
                "Exact ordered invocation arguments, unmodified; omission means an empty list. May contain sensitive values. Children independently select observation; no implicit propagation. Select terminal JSON, not child event streams.",
                true,
                array(Rule::Text(false)),
            ),
            json!([]),
        ),
    ])
}

fn history() -> Rule {
    array(Rule::Alternatives(vec![
        object(vec![
            required(
                "type",
                "Conversation entry kind.",
                false,
                Rule::Exact(json!("message")),
            ),
            required(
                "message",
                "Caller-supplied prepared message.",
                false,
                object(vec![
                    required(
                        "role",
                        "Prepared Turn message role.",
                        false,
                        Rule::Choices(vec!["user", "assistant", "developer"]),
                    ),
                    text(
                        "content",
                        "Message text; preserved, not summarized or assembled by Run.",
                        true,
                    ),
                ]),
            ),
        ]),
        object(vec![
            required(
                "type",
                "Conversation entry kind.",
                false,
                Rule::Exact(json!("continuation")),
            ),
            required(
                "continuation",
                "Opaque provider continuation/reasoning JSON retained verbatim structurally. Its semantic acceptance belongs to Turn.",
                true,
                Rule::Any,
            ),
        ]),
        object(vec![
            required(
                "type",
                "Conversation entry kind.",
                false,
                Rule::Exact(json!("tool_result")),
            ),
            text(
                "id",
                "Provider tool call correlation ID, preserved unchanged.",
                false,
            ),
            required(
                "output",
                "Tool response JSON; may contain secrets. Caller-supplied initial outputs are preserved. Run does not invent evidence or retrieval availability.",
                true,
                Rule::Any,
            ),
        ]),
    ]))
}
fn config_fields() -> Vec<Field> {
    vec![
        default(required("return_context","Return complete carry-forward input on successful completion",false,Rule::Boolean),json!(false)),
        default(required("include_evidence","Include detailed diagnostic evidence in the terminal product",false,Rule::Boolean),json!(false)),
        default(required("output_mode", "Single terminal product or provisional text frames followed by the unchanged terminal product. Streaming text is not conversation history or tool authorization.", false, Rule::Choices(vec!["single", "stream"])),json!("single")),
        omitted(required("recording","Optional required close-to-receipt persistence. Omission is stateless. No fallback, retry, inherited sockets or automatic database initialization.",false,object(vec![
            omitted(required("submission","Immutable submission provenance, separate from the initiating actor; omission uses direct submission defaults.",false,Rule::SubmissionOrigin)),
            default(required("actor","Interaction submitter provenance, not a conversation role.",false,Rule::Actor),json!({"kind":"user"})),
            required("state_endpoint","Explicit State executable and arguments on Run host.",false,endpoint()),
            required("database_path","Explicit initialized State database on State host.",false,Rule::AbsolutePath),
            default(required("busy_timeout_ms","SQLite lock wait in milliseconds; zero disables waiting.",false,Rule::Integer(0,2147483647)),json!(10000)),
            required("scope","Explicit scope selection. A scope_id selects scoped history; standalone selects ID-only storage, never a global null bucket.",false,Rule::Alternatives(vec![
                object(vec![required("type","Scoped history.",false,Rule::Exact(json!("scoped"))),required("scope_id","Independent history scope.",false,Rule::Identifier),required("expected_history_head","Context history boundary at preparation.",false,Rule::Integer(0,i64::MAX as u64))]),
                object(vec![required("type","ID-only standalone interaction; no shared history bucket.",false,Rule::Exact(json!("standalone")))]),
            ])),
            default(required("timeout_seconds","Per-State invocation budget; recording cleanup is separate and bounded.",false,Rule::Integer(1,3600)),json!(30)),
        ]))),
        required("credentials", "Exactly one fixed Auth source or supplied snapshot; no fallback or initial preflight.", true,
            Rule::Alternatives(vec![
                object(vec![required("type","Auth source",false,Rule::Exact(json!("auth"))),
                    required("source","Fixed account source",false,object(vec![
                        omitted(required("directory","Auth store on the Auth host.",true,Rule::AbsolutePath)),
                        required("endpoint","Auth endpoint",false,endpoint()),
                        required("account_id","Pinned account",false,Rule::AuthAccountId)]))]),
                object(vec![required("type","Supplied snapshot",false,Rule::Exact(json!("snapshot"))),
                    text("access_token","Sensitive token passed only to Turn",true),
                    required("expires_at","Snapshot expiry checked by Turn",true,Rule::Integer(0,u64::MAX))]),
            ])),
        required(
            "settings",
            "Prepared model settings forwarded to Turn; model support and provider validation are endpoint-owned.",
            false,
            object(vec![
                required(
                    "model",
                    "Caller-selected nonempty model name, unmodified. No implicit model.",
                    false,
                    Rule::Text(true),
                ),
                required("instructions","Prepared instructions, passed unchanged.",true,Rule::Text(false)),
                required("reasoning_effort","Explicit Turn reasoning effort.",false,Rule::Choices(vec!["none","minimal","low","medium","high","xhigh","max","ultra"])),
                default(required("reasoning_summary","Explicit provider summary request; independent of frontend visibility. Existing selections are preserved.",false,Rule::Choices(vec!["none","concise","detailed"])),json!("detailed")),
                required("reasoning_context","Explicit Turn reasoning continuation selection.",false,Rule::Choices(vec!["current_turn","all_turns"])),
                Field { name:"reasoning_mode",description:"Turn reasoning mode.",sensitive:false,presence:Presence::Omitted,rule:Rule::Choices(vec!["standard","pro"]) },
                Field { name:"text_verbosity",description:"Turn text verbosity.",sensitive:false,presence:Presence::Omitted,rule:Rule::Choices(vec!["low","medium","high"]) },
                Field { name:"output_format",description:"Shared Turn native answer-format setting, forwarded unchanged; schema contents and provider capabilities are not checked locally.",sensitive:false,presence:Presence::Omitted,rule:Rule::Any },
                Field { name:"tool_choice",description:"Shared Turn tool-selection shape; named choices are checked against discovered tools by Turn.",sensitive:false,presence:Presence::Omitted,rule:Rule::Any },
                default(required("parallel_tool_calls","Allow multiple tool calls per provider response; Run still executes them sequentially in returned order.",false,Rule::Boolean),json!(true)),
                Field { name:"max_output_tokens",description:"Turn output-token limit.",sensitive:false,presence:Presence::Omitted,rule:Rule::Integer(1,u64::MAX) },
            ]),
        ),
        required(
            "turn_endpoint",
            "Required explicit Turn endpoint, even when unused. One provider exchange per invocation.",
            false,
            endpoint(),
        ),
        omitted(required("response_url","Optional complete provider Responses HTTP(S) URL, passed unchanged to Turn. Omission uses Turn's default. URL semantics and network access belong to Turn; no fallback to another address.",false,Rule::Text(true))),
        required(
            "execute_endpoint",
            "Required explicit Execute endpoint, even when unused. Tool calls are strictly sequential.",
            false,
            endpoint(),
        ),
        default(required("runtime","Frozen Execute component-to-gate mapping.",true,Rule::Runtime),json!({"gate_sockets":{}})),
        Field {name:"workdir",description:"Default directory on the tool execution host; passed unchanged to Execute, never interpreted on the client.",sensitive:false,presence:Presence::Omitted,rule:nullable(Rule::Workdir)},
        default(required("tool_config","Invocation-only config keyed by exact selected executable path; passed only to Execute, never model/history.",true,Rule::ToolConfigs),json!({})),
        default(
            required(
                "tool_binaries",
                "Explicit tool executable paths on execution host. Nonempty elements; no scanning/substitution. Empty/omitted means no Execute calls or artifact allocation. Endpoint-owned path/resource validation.",
                false,
                array(Rule::Text(true)),
            ),
            json!([]),
        ),
        default(
            required(
                "artifact",
                "Optional Run-coordinated Artifact retention. Binary/store paths belong to the configured Artifact host, independent of Execute placement. Retention/retrieval claims require acknowledged evidence.",
                false,
                nullable(object(vec![
                    omitted(required("ssh","Optional Artifact SSH placement.",false,Rule::Ssh)),
                    text(
                        "binary",
                        "Explicit Artifact executable on its configured host; not locally probed.",
                        false,
                    ),
                    text(
                        "store_root",
                        "Selected store root on the Artifact host; never accessed by Run or Execute.",
                        false,
                    ),
                    default(
                        required(
                            "preview",
                            "Optional mechanical preview configuration; omission/null means no previews. Semantic path validation belongs to Artifact.",
                            false,
                            nullable(object(vec![default(
                                required(
                                    "exclude_paths",
                                    "Artifact-owned exclusion values, passed unchanged; omission means no exclusions. Run validates only the public array shape, not path semantics.",
                                    false,
                                    array(Rule::Any),
                                ),
                                json!([]),
                            )])),
                        ),
                        Value::Null,
                    ),
                ])),
            ),
            Value::Null,
        ),
        default(
            required(
                "max_turns",
                "Optional caller budget for completed provider turns; omission/null means no count limit. Reaching an explicit budget stops before another request (limit/3).",
                false,
                nullable(Rule::Integer(1, usize::MAX as u64)),
            ),
            Value::Null,
        ),
        default(
            required(
                "max_tool_calls",
                "Optional caller budget for completed correlated tool responses; omission/null means no count limit, zero prohibits tools. Limit does not retry or roll back effects.",
                false,
                nullable(Rule::Integer(0, usize::MAX as u64)),
            ),
            Value::Null,
        ),
        default(required("tool_call_bytes", "Full call byte budget including arguments. Fresh calls always appear once.", false, Rule::Integer(1,usize::MAX as u64)), json!(super::default_tool_call_bytes())),
        default(required("tool_interaction_window", "Keep the latest N tool interactions by call ID, including their results and references. Fresh batches appear once.", false, Rule::Integer(1,usize::MAX as u64)), json!(super::default_tool_interaction_window())),
        default(required("tool_result_bytes", "Full result byte budget. Fresh results always appear once.", false, Rule::Integer(1,usize::MAX as u64)), json!(super::default_tool_result_bytes())),
        default(required("assistant_message_window", "Recent Turns containing assistant messages.", false, Rule::Integer(1,100_000)), json!(super::default_continuation_window())),
        default(required("reasoning_summary_window", "Recent reasoning items with readable summaries.", false, Rule::Integer(1,100_000)), json!(super::default_continuation_window())),
        default(required("encrypted_reasoning_window", "Recent encrypted reasoning items.", false, Rule::Integer(1,100_000)), json!(super::default_continuation_window())),
        default(
            required(
                "dynamic_reasoning",
                "Offer the discovered set_reasoning_effort tool to the model. Disabling leaves manual runtime reasoning controls unchanged.",
                false,
                Rule::Boolean,
            ),
            json!(super::DEFAULT_DYNAMIC_REASONING),
        ),
        default(
            required(
                "request_timeout_seconds",
                "Zero means no duration limit. Turn request deadline seconds, also supplied to Turn; Run endpoint budget adds 30 seconds. Interrupted effects remain uncertain; bounded cleanup adds at most three seconds, no retry.",
                false,
                Rule::Integer(0, 3600),
            ),
            json!(0),
        ),
        default(
            required(
                "tool_timeout_seconds",
                "Zero means no duration limit. Tool/discovery timeout seconds supplied to Execute; Run endpoint budget is timeout times (selected tool count + 1), plus 30 seconds. Interrupted effects remain uncertain; bounded cleanup adds at most three seconds, no retry.",
                false,
                Rule::Integer(0, 3600),
            ),
            json!(0),
        ),
    ]
}
fn definition() -> Rule {
    object(vec![
        required("trace_id", "Activity-wide UUID supplied by the initiator.", false, Rule::TraceId),
        required(
            "protocol",
            "Common executable protocol.",
            false,
            Rule::Exact(json!("mrc-component")),
        ),
        required("version", "Protocol version.", false, Rule::Exact(json!(1))),
        required(
            "operation",
            "Run operation.",
            false,
            Rule::Exact(json!("run")),
        ),
        required(
            "input",
            "Prepared work.",
            true,
            object(vec![omitted(required("tool_targets","Declared model access to each routed component.",false,Rule::ToolTargets)),omitted(required("history_window","Prepared interaction window and required retrieval binding.",false,Rule::HistoryWindow)),omitted(required("turn_number", "Prepared interaction ordinal, not a model-call counter.", false, Rule::Nullable(Box::new(Rule::Integer(1,u64::MAX))))), required("history", "Supplied prior context; never new recording items.", true, history()),
                required("items", "Ordered new interaction input, separate from prior history. Config is not content.", true, history())]),
        ),
        required(
            "config",
            "Explicit execution choices.",
            true,
            object(config_fields()),
        ),
        omitted(required("mailbox","Exact instance consumer binding; no Host/local fallback.",true,Rule::Mailbox)),
        omitted(required(
            "request_id",
            "Correlation only; 1–256 UTF-8 bytes.",
            false,
            Rule::RequestId,
        )),
        default(required("output_targets","Frozen output selections.",true,Rule::Outputs),json!([])),
        default(required("result_delivery","Required stdout or live selected targets.",false,Rule::Choices(vec!["stdout","targets"])),json!("stdout")),
    ])
}
/// Validate every owned invariant and insert declared defaults at Input only.
pub fn normalize(value: &mut Value) -> Result<(), Failure> {
    crate::correlation::required_trace(value).map_err(|_|invalid())?;
    definition().normalize(value)?;
    if let Some(binding)=value.get("mailbox") {
        let binding:super::super::mailbox::Binding=serde_json::from_value(binding.clone()).map_err(|_|invalid())?;
        let trace:crate::TraceId=serde_json::from_value(value["trace_id"].clone()).map_err(|_|invalid())?;
        if binding.invocation_id!=trace{return Err(invalid());}
    }
    Ok(())
}

pub fn request_schema() -> Value { definition().schema() }
pub fn request_id_schema() -> Value { Rule::RequestId.schema() }

impl Rule {
    fn property(&self, key: &str) -> Option<&Rule> {
        match self {
            Self::Object(fields) => fields.iter().find(|f| f.name == key).map(|f| &f.rule),
            Self::Nullable(rule) => rule.property(key),
            Self::Alternatives(rules) => rules.iter().find_map(|rule| rule.property(key)),
            _ => None,
        }
    }

}

pub fn validate_execution(value:&mut Value)->Result<(),Failure> {
 object(config_fields().into_iter().filter(|f|!matches!(f.name,"credentials"|"recording"|"return_context")).collect()).normalize(value)
}

#[cfg(test)]
mod ssh_tests {
    use super::*;
    #[test]
    fn invocation_rules_accept_ssh_and_reject_invalid_connections() {
        let mut value=json!({"command":"/opt/mrc/bin/mrc-execute","args":["invoke"],"ssh":{"ssh_binary":"/usr/bin/ssh","destination":"server1","config_file":"/home/me/.ssh/config"}});
        assert!(endpoint().normalize(&mut value).is_ok());
        assert!(endpoint().schema()["properties"].get("ssh").is_some());
        value["ssh"]["destination"]=json!("-bad");
        assert!(endpoint().normalize(&mut value).is_err());
    }
    #[test]
    fn artifact_transport_is_selected_independently_of_execute() {
        let field=config_fields().into_iter().find(|f|f.name=="artifact").unwrap();
        let mut value=json!({"binary":"/remote-only/mrc-artifact","store_root":"/artifact-owned/store","ssh":{"ssh_binary":"/usr/bin/ssh","destination":"artifact-host","config_file":"/home/me/.ssh/config"}});
        field.rule.normalize(&mut value).unwrap();
        let options:super::super::super::artifact::ArtifactOptions=serde_json::from_value(value).unwrap();
        assert_eq!(options.ssh.unwrap().destination,"artifact-host");
    }

}
