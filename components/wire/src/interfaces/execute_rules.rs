//! Execute interface input rules: schema projection, default insertion and validation.
//! Capture is execution-owned; durable storage configuration belongs to Run.
use super::Failure;
use serde_json::{Value, json};

pub const MAX_INPUT_BYTES: u64 = 16_777_216;
pub const DEFAULT_TIMEOUT_SECONDS: u64 = 0;
pub const MAX_TIMEOUT_SECONDS: u64 = 3600;
// Defaults are applied only by the Input rule model.
pub(crate) fn default_timeout_seconds() -> u64 {
    DEFAULT_TIMEOUT_SECONDS
}
const TOOL_NAME_CHARACTERS: &str =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_";
pub const DISCOVERY_ARGUMENTS: [&str; 2] = ["describe", "--json"];
pub const HELP_ARGUMENTS: [&str; 2] = ["--help", "-h"];
pub const VERSION_ARGUMENTS: [&str; 2] = ["--version", "-V"];
pub const TOOL_REQUEST_BYTES: usize = 1_048_576;
pub const TOOL_DISCOVERY_OUTPUT_BYTES: usize = 1_048_576;
pub const TOOL_OUTPUT_BYTES: usize = 16_777_216;


#[derive(Clone)]
enum Shape {
    Bool,
    Outputs,
    Delivery,
    TraceId,
    OpaqueObject,
    ToolConfigs,
    Runtime,
    Catalog,
    String { min: usize },
    ToolName,
    Integer { min: u64, max: u64 },
    Constant(Value),
    Array(Box<Rule>),
    Object(Vec<Field>),
    Nullable(Box<Rule>),
}
#[derive(Clone)]
struct Rule {
    shape: Shape,
    description: &'static str,
    sensitive: bool,
    constraints: Vec<Constraint>,
}
#[derive(Clone)]
struct Field {
    name: &'static str,
    rule: Rule,
    required: bool,
    default: Option<Value>,
}
#[derive(Clone)]
enum Constraint {
    AbsolutePath,
    SessionId,
    ToolPath,
    UniqueCallIds,
    RequestId,
}
impl Constraint {
    fn metadata(&self) -> Value {
        match self {
            Self::SessionId => json!({"id":"host-session-reference", "description":"Opaque explicit Host execution-session reference, 1..256 UTF-8 bytes without NUL. No lookup or inference."}),
            Self::RequestId => json!({"id":"request-id-bytes", "max_bytes":256}),
            Self::AbsolutePath => json!({"id":"execution-workdir", "description":"Absolute NUL-free directory on the tool execution host; no local filesystem resolution."}),
            Self::ToolPath => {
                json!({"id":"explicit-tool-path", "description":"Nonempty, NUL-free caller-selected executable path on the execution host, resolved relative to Execute's cwd when not absolute; never searched through PATH. Missing executables produce explicit process/evidence failure."})
            }

            Self::UniqueCallIds => {
                json!({"id":"call-correlation", "description":"Call IDs must be nonempty and distinct, including IDs retained by this host/workspace. The entire batch is checked before any call; names must be registered by discovery. Calls run strictly in order, stop at first failure and never retry. Tool requests including selected capture directory must fit the byte limit.", "max_tool_request_bytes":TOOL_REQUEST_BYTES})
            }
        }
    }
    fn validate(&self, value: &Value) -> bool {
        match self {
            Self::SessionId => value.as_str().is_some_and(|s| super::super::state::identifier(s).is_ok()),
            Self::RequestId => value.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256),
            Self::AbsolutePath => value.as_str().is_some_and(|path|crate::interfaces::invocation::absolute(path).is_ok()),
            Self::ToolPath => value.as_str().is_some_and(|s| !s.is_empty() && !s.contains('\0')),
            Self::UniqueCallIds => {
                let mut ids = std::collections::HashSet::new();
                value.as_array().is_some_and(|calls| {
                    calls.iter().all(|c| {
                        c["id"]
                            .as_str()
                            .is_some_and(|id| !id.is_empty() && ids.insert(id))
                    })
                })
            }
        }
    }
}
impl Rule {
    fn new(shape: Shape, description: &'static str) -> Self {
        Self {
            shape,
            description,
            sensitive: false,
            constraints: vec![],
        }
    }
    fn sensitive(mut self) -> Self {
        self.sensitive = true;
        self
    }
    fn constraint(mut self, constraint: Constraint) -> Self {
        self.constraints.push(constraint);
        self
    }
    fn schema(&self) -> Value {
        let mut schema = match &self.shape {
            Shape::Bool => json!({"type":"boolean"}),
            Shape::Catalog => {
                // Catalogs contain public discovery facts, never per-tool config.
                fn mark(schema:&mut Value){
                    if let Some(properties)=schema.get_mut("properties").and_then(Value::as_object_mut){
                        for property in properties.values_mut(){
                            if let Some(allowed)=property.as_bool(){*property=if allowed{json!({})}else{json!({"not":{}})};}
                            property["x-mrc-sensitive"]=json!(false);mark(property);
                        }
                    }
                    if let Some(items)=schema.get_mut("items"){mark(items);}
                    for key in ["anyOf","oneOf","allOf"]{if let Some(variants)=schema.get_mut(key).and_then(Value::as_array_mut){for variant in variants{mark(variant);}}}
                }
                let mut schema=crate::schemas::generated::<super::Catalog>();mark(&mut schema);schema
            },
            Shape::Runtime => crate::schemas::generated::<super::super::runtime_gate::Routes>(),
            Shape::Outputs => crate::output::targets_schema(),
            Shape::Delivery => crate::schemas::generated::<crate::output::ResultDelivery>(),
            Shape::TraceId => crate::correlation::schema(),
            Shape::ToolConfigs => json!({"type":"object","additionalProperties":{"type":"object"},"description":"Protected per-executable config keyed by exact caller-supplied path; no prompt or socket inheritance"}),
            Shape::OpaqueObject => json!({"type":"object"}),
            Shape::String { min } => json!({"type":"string", "minLength":min}),
            Shape::ToolName => {
                json!({"type":"string", "minLength":1, "pattern":format!("^[{TOOL_NAME_CHARACTERS}]+$")})
            }
            Shape::Integer { min, max } => json!({"type":"integer","minimum":min,"maximum":max}),
            Shape::Constant(value) => json!({"const":value}),
            Shape::Array(item) => json!({"type":"array","items":item.schema()}),
            Shape::Nullable(inner) => json!({"anyOf":[inner.schema(),{"type":"null"}]}),
            Shape::Object(fields) => {
                let mut properties = serde_json::Map::new();
                let mut required = vec![];
                for field in fields {
                    let mut s = field.rule.schema();
                    if !field.rule.sensitive {
                        if let Some(default) = &field.default { s["default"] = default.clone(); }
                    }
                    properties.insert(field.name.into(), s);
                    if field.required {
                        required.push(field.name);
                    }
                }
                json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
            }
        };
        schema["description"] = json!(self.description);
        schema["x-mrc-sensitive"] = json!(self.sensitive);
        if matches!(&self.shape, Shape::Integer { .. })
            || matches!(&self.shape, Shape::Constant(value) if value.is_number())
        {
            schema["x-mrc-runtime-constraints"] = json!([{"id":"unsigned-integer-wire", "description":"Integer fields use unsigned integer JSON tokens, not decimal or exponent notation, as required by typed wire conversion."}]);
        }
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
    fn normalize(&self, value: &mut Value) -> Result<(), Failure> {
        let valid = match &self.shape {
            Shape::Bool => value.is_boolean(),
            Shape::Catalog => serde_json::from_value::<super::Catalog>(value.clone()).is_ok_and(|c|crate::validation::Validate::validate(&c).is_ok()),
            Shape::Runtime => serde_json::from_value::<super::super::runtime_gate::Routes>(value.clone()).is_ok_and(|r|crate::validation::Validate::validate(&r).is_ok()),
            Shape::Outputs => crate::output::valid_value(value),
            Shape::Delivery => serde_json::from_value::<crate::output::ResultDelivery>(value.clone()).is_ok(),
            Shape::TraceId => value.as_str().is_some_and(|s|crate::TraceId::parse(s).is_ok()),
            Shape::ToolConfigs => {
                value.as_object().is_some_and(|m|m.values().all(|v|v.is_object() && v.get("runtime_gate").is_none()))
            },
            Shape::OpaqueObject => value.is_object(),
            Shape::String { min } => value.as_str().is_some_and(|s| s.chars().count() >= *min),
            Shape::ToolName => value.as_str().is_some_and(valid_name),
            Shape::Integer { min, max } => value.as_u64().is_some_and(|n| n >= *min && n <= *max),
            Shape::Constant(expected) => value == expected,
            Shape::Array(item) => {
                let values = value
                    .as_array_mut()
                    .ok_or_else(|| Failure::new("input_invalid"))?;
                for value in values {
                    item.normalize(value)?;
                }
                true
            }
            Shape::Object(fields) => {
                let object = value
                    .as_object_mut()
                    .ok_or_else(|| Failure::new("input_invalid"))?;
                if object
                    .keys()
                    .any(|key| !fields.iter().any(|f| f.name == key))
                {
                    return Err(Failure::new("input_invalid"));
                }
                for field in fields {
                    if !object.contains_key(field.name) {
                        if let Some(default) = &field.default {
                            object.insert(field.name.into(), default.clone());
                        } else if field.required {
                            return Err(Failure::new("input_invalid"));
                        }
                    }
                    if let Some(value) = object.get_mut(field.name) {
                        field.rule.normalize(value)?;
                    }
                }
                true
            }
            Shape::Nullable(inner) => {
                if !value.is_null() {
                    inner.normalize(value)?;
                }
                true
            }
        };
        if !valid {
            return Err(Failure::new("input_invalid"));
        }
        for constraint in &self.constraints {
            if !constraint.validate(value) {
                return Err(Failure::new(match constraint {
                    Constraint::UniqueCallIds => "duplicate_or_empty_call_id",
                    _ => "input_invalid",
                }));
            }
        }
        Ok(())
    }
}
fn string(description: &'static str, min: usize) -> Rule {
    Rule::new(Shape::String { min }, description)
}
fn object(description: &'static str, fields: Vec<Field>) -> Rule {
    Rule::new(Shape::Object(fields), description)
}
fn array(description: &'static str, item: Rule) -> Rule {
    Rule::new(Shape::Array(Box::new(item)), description)
}
fn required(name: &'static str, rule: Rule) -> Field {
    Field {
        name,
        rule,
        required: true,
        default: None,
    }
}
fn optional(name: &'static str, rule: Rule, default: Option<Value>) -> Field {
    Field {
        name,
        rule,
        required: false,
        default,
    }
}
fn nullable(rule: Rule) -> Rule {
    Rule::new(Shape::Nullable(Box::new(rule.clone())), rule.description)
}
fn timeout() -> Rule {
    Rule::new(
        Shape::Integer {
            min: 0,
            max: MAX_TIMEOUT_SECONDS,
        },
        "Per-tool discovery/call deadline in seconds; zero or omission means no duration limit. Cleanup/drain are separately bounded.",
    )
}
fn call() -> Rule {
    object(
        "One correlated tool call. Execute routes it to its discovered executable; the tool owns argument validation.",
        vec![
            required(
                "id",
                string(
                    "Caller-owned correlation ID, unique within this host and retained workspace.",
                    1,
                )),
            required(
                "name",
                Rule::new(
                    Shape::ToolName,
                    "Registered tool name from one-shot tool discovery.",
                )),
            required(
                "arguments",
                Rule::new(
                    Shape::OpaqueObject,
                    "Tool-owned argument object (may contain credentials or command data).",
                )
                .sensitive()),
        ],
    )
}
fn operation_rule(op: &str) -> Result<Rule, Failure> {
    let mut fields = vec![];
    let mut input_fields = vec![];
    let description = match op {
        "describe" | "execute" => {
            fields.extend([
                optional("capture",Rule::new(Shape::Bool,"Transfer execution evidence as ordered bounded stdout frames before the terminal product. No durable storage is selected by Execute."),Some(json!(false))),
                optional("runtime",Rule::new(Shape::Runtime,"Component-to-gate socket bindings on the execution host.").sensitive(),Some(json!({"gate_sockets":{}}))),
                optional("workdir",nullable(string("Default working directory on the tool execution host.",1).constraint(Constraint::AbsolutePath)),None),
                optional("session_id",nullable(string("Explicit Host execution-session reference for tools declaring a config binding.",1).constraint(Constraint::SessionId)),None),
                optional("tool_config",Rule::new(Shape::ToolConfigs,"Protected configuration for selected tool executables." ).sensitive(),Some(json!({}))),
                required("paths",array("Explicit tool executables, discovered sequentially using one describe_tools request. Empty list is accepted.",string("Caller-selected tool executable path.",1).constraint(Constraint::ToolPath))),
                optional("timeout_seconds",timeout(),Some(json!(default_timeout_seconds()))),
            ]);
            if op == "execute" {
                fields.push(optional("catalog",nullable(Rule::new(Shape::Catalog,"Pinned Execute discovery product. With a catalog, paths must be empty and no executable is rediscovered.")),Some(Value::Null)));
                input_fields.push(required(
                    "calls",
                    array(
                        "Strictly sequential correlated calls. Empty list is accepted.",
                        call(),
                    )
                    .constraint(Constraint::UniqueCallIds)));
                "Discover the explicit tool executables, validate a batch and execute strictly sequentially, stopping on first failure. Preserve partial protocol/process evidence without retries."
            } else {
                fields.push(optional("catalog_only",Rule::new(Shape::Bool,"Discover the catalogue without validating runtime bindings; no tools are executed. Defaults to false, retaining normal route validation."),Some(json!(false))));
                "Discover explicit tool descriptions sequentially, without tool execution or observation connection. Optional capture transfers exchange evidence."
            }
        }
        _ => return Err(Failure::new("input_invalid")),
    };

    let config = object("Execution choices and dependencies.", fields);
    Ok(object(description, vec![
        required("trace_id", Rule::new(Shape::TraceId, "Activity-wide UUID supplied by the initiator.")),
        required("protocol", Rule::new(Shape::Constant(json!("mrc-component")), "Common protocol.")),
        required("version", Rule::new(Shape::Constant(json!(1)), "Protocol version.")),
        required("operation", Rule::new(Shape::Constant(json!(op)), "Operation selector.")),
        required("input", object("Requested work.", input_fields)),
        required("config", config),
        optional("request_id", request_id_rule(), None),
        optional("output_targets", Rule::new(Shape::Outputs,"Frozen output selections."), Some(json!([]))),
        optional("result_delivery", Rule::new(Shape::Delivery,"Result transport."), Some(json!("stdout"))),
    ]))
}

fn request_id_rule() -> Rule {
    string("Correlation only; 1 through 256 UTF-8 bytes.", 1).constraint(Constraint::RequestId)
}
pub fn normalize_request(value: &mut Value) -> Result<(), Failure> {
    crate::correlation::required_trace(value).map_err(|_|Failure::new("input_invalid"))?;
    let op = value["operation"].as_str()
        .ok_or_else(|| Failure::new("input_invalid"))?.to_owned();
    operation_rule(&op)?.normalize(value)?;
    if matches!(op.as_str(),"describe"|"execute") {
        let paths=value["config"]["paths"].as_array().expect("validated paths");
        let catalog=value["config"].get("catalog").filter(|v|!v.is_null());
        if catalog.is_some()&&!paths.is_empty() {return Err(Failure::new("input_invalid"));}
        if value["config"]["tool_config"].as_object().expect("validated map").keys().any(|key| !paths.iter().any(|p|p.as_str()==Some(key)) && !catalog.is_some_and(|c|c["registrations"].as_array().is_some_and(|rs|rs.iter().any(|r|r["path"].as_str()==Some(key))))) { return Err(Failure::new("input_invalid")); }
    }
    Ok(())
}
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| TOOL_NAME_CHARACTERS.contains(c))
}

pub fn request_schema(operation: &str) -> Result<Value, Failure> {
    Ok(operation_rule(operation)?.schema())
}
pub fn empty_schema(description: &'static str) -> Value {
    object(description, vec![]).schema()
}
