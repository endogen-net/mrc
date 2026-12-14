//! Source navigation contracts. Parsing and filesystem behavior belong to tool-code.
use crate::{
    tools::Description,
    validation::{Invalid, Validate},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub const COMPONENT: &str = "mrc-tool-code";
pub const MAX_REQUEST: usize = 1024 * 1024;
pub const MAX_RESPONSE: usize = 4 * 1024 * 1024;
pub const NAMES: [&str; 3] = ["code_outline", "code_read_item", "code_find_declarations"];
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub cwd: super::tool_files::FilePath,
}
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Function,
    Struct,
    Enum,
    Trait,
    Impl,
    Module,
    Type,
    Const,
    Static,
    Macro,
    Field,
    Variant,
}
/// Locations are zero-based UTF-8 byte offsets; end offsets are exclusive.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum Selector {
    Name {
        #[schemars(length(min = 1, max = 256), extend("x-max-utf8-bytes" = 256))]
        name: String,
        scope: Option<Vec<String>>,
        kind: Option<Kind>,
    },
    Byte {
        offset: usize,
    },
}
fn limit() -> usize {
    100
}
fn depth() -> usize {
    1
}
fn yes() -> bool {
    true
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OutlineInput {
    pub path: super::tool_files::FilePath,
    pub selector: Option<Selector>,
    #[serde(default = "depth")]
    #[schemars(range(min = 1, max = 8))]
    pub depth: usize,
    #[serde(default = "limit")]
    #[schemars(range(min = 1, max = 100))]
    pub limit: usize,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadInput {
    pub path: super::tool_files::FilePath,
    pub selector: Selector,
    pub expected_sha256: Option<super::tool_files::Hash>,
    #[serde(default = "yes")]
    pub include_attached: bool,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindInput {
    #[schemars(length(min = 1, max = 16))]
    pub paths: Vec<super::tool_files::FilePath>,
    #[schemars(length(min = 1, max = 256), extend("x-max-utf8-bytes" = 256))]
    pub name: String,
    pub kind: Option<Kind>,
    #[serde(default)]
    pub substring: bool,
    #[serde(default = "limit")]
    #[schemars(range(min = 1, max = 100))]
    pub limit: usize,
}
pub enum Operation {
    Describe,
    InvalidArguments(Invalid, String),
    Outline(OutlineInput),
    Read(ReadInput),
    Find(FindInput),
}
pub struct Request {
    pub trace_id: crate::TraceId,
    pub request_id: Option<String>,
    pub operation: Operation,
    pub config: Option<Config>,
    pub output_targets: Vec<crate::output::Target>,
    pub result_delivery: crate::output::ResultDelivery,
}
fn decode<'de, T: serde::de::DeserializeOwned>(v: impl serde::Deserializer<'de>) -> Result<T, Invalid> {
    T::deserialize(v).map_err(|_| Invalid("invalid code tool shape"))
}
fn page(n: usize) -> Result<(), Invalid> {
    if (1..=100).contains(&n) {
        Ok(())
    } else {
        Err(Invalid("invalid result limit"))
    }
}
fn selector(s: &Selector) -> Result<(), Invalid> {
    if let Selector::Name { name, scope, .. } = s {
        if name.is_empty()
            || name.len() > 256
            || scope
                .as_ref()
                .is_some_and(|v| v.len() > 64 || v.iter().any(|s| s.is_empty() || s.len() > 1024))
        {
            return Err(Invalid("selector.name requires 1 to 256 UTF-8 bytes and selector.scope accepts up to 64 names of 1 to 1024 bytes each"));
        }
    }
    Ok(())
}
fn operation(name: &str, v: &Value) -> Result<Operation, Invalid> {
    Ok(match name {
        "code_outline" => {
            let a: OutlineInput = decode(v)?;
            page(a.limit)?;
            if !(1..=8).contains(&a.depth) {
                return Err(Invalid("invalid outline depth"));
            }
            if let Some(s) = &a.selector {
                selector(s)?;
            }
            Operation::Outline(a)
        }
        "code_read_item" => {
            let a: ReadInput = decode(v)?;
            selector(&a.selector)?;
            Operation::Read(a)
        }
        "code_find_declarations" => {
            let a: FindInput = decode(v)?;
            page(a.limit)?;
            if a.paths.is_empty() || a.paths.len() > 16 || a.name.is_empty() || a.name.len() > 256 {
                return Err(Invalid("invalid declaration search"));
            }
            Operation::Find(a)
        }
        _ => return Err(Invalid("unknown code operation")),
    })
}
impl Request {
    pub fn parse_invocation(v: Value) -> Result<Self, Invalid> {
        let e: crate::component::Request<Value, Value> = decode(v)?;
        e.validate()?;
        let (operation, config) = if e.operation == "describe_tools" {
            decode::<Empty>(e.input)?;
            decode::<Empty>(e.config)?;
            (Operation::Describe, None)
        } else {
            if !NAMES.contains(&e.operation.as_str()) {
                return Err(Invalid("unknown code operation"));
            }
            let cfg: Config = decode(e.config)?;
            super::invocation::absolute(&cfg.cwd.0)?;
            let operation = operation(&e.operation, &e.input).unwrap_or_else(|cause| {
                let message = super::tool_files::rejection(&e.input, arguments_schema(&e.operation), cause);
                Operation::InvalidArguments(cause, message)
            });
            (operation, Some(cfg))
        };
        Ok(Self {
            trace_id: e.trace_id,
            request_id: e.request_id,
            operation,
            config,
            output_targets: e.output_targets,
            result_delivery: e.result_delivery,
        })
    }
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Range {
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub kind: Kind,
    pub name: String,
    pub scope: Vec<String>,
    pub range: Range,
    pub attached_start_byte: usize,
    pub signature: String,
    pub signature_truncated: bool,
    pub children: usize,
    pub has_error: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileResult {
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
    pub parse_has_error: bool,
    pub extraction_complete: bool,
    pub declarations: Vec<Declaration>,
    pub source: Option<String>,
    pub source_range: Option<Range>,
    /// ok, not_found, ambiguous, stale, or item_too_large.
    pub selection: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Omission {
    pub path: Option<String>,
    pub reason: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CodeResult {
    pub files: Vec<FileResult>,
    pub omissions: Vec<Omission>,
    pub result_complete: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OperationErrorResult {
    pub is_error: bool,
    pub error: crate::tools::OperationError,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PartialResult {
    pub result_complete: bool,
}
pub fn arguments_schema(name: &str) -> Value {
    match name {
        "describe_tools" => crate::schemas::generated::<Empty>(),
        "code_outline" => crate::schemas::generated::<OutlineInput>(),
        "code_read_item" => crate::schemas::generated::<ReadInput>(),
        "code_find_declarations" => crate::schemas::generated::<FindInput>(),
        _ => unreachable!(),
    }
}
pub fn descriptions() -> Vec<Description> {
    NAMES.iter().map(|name| Description {version:1,name:(*name).into(),parameters:arguments_schema(name),
        description:format!("{} Rust only, parsed from current disk bytes per call; no cache, macro expansion, cfg evaluation or semantic resolution. Byte offsets are zero-based UTF-8, end-exclusive; lines are one-based. Hashes identify source versions. Partial parsing and limits are explicit. Relative paths use configured cwd.",match *name {
            "code_outline"=>"Outline declarations and signatures in one file. Default depth 1; optionally select a container and expand its children. Ambiguity returns candidates.",
            "code_read_item"=>"Read one complete declaration, optionally with attached docs/attributes. Select by name/scope/kind, or reuse a declaration from outline/find with selector {by:byte,offset:range.start_byte} and its file expected_sha256 (innermost item). Reject stale expected_sha256; oversized items return ranges, never partial source.",
            _=>"Find declarations by exact name (or explicit substring) and optional kind in 1–16 explicit files/directories. No symlink traversal or gitignore processing. Skips .git and target directories; at most depth 20, 20000 entries, 128 files, 32 MiB source and 100 results. Reissue narrower requests after omissions.",
        }),capture_directory:false,working_directory_config:Some("cwd".into()),host_session_config:None,runtime_target:None,
    }).collect()
}
fn hoist(mut s: Value, defs: &mut serde_json::Map<String, Value>) -> Value {
    let obj = s.as_object_mut().unwrap();
    if let Some(d) = obj.remove("$defs") {
        defs.extend(d.as_object().unwrap().clone());
    }
    obj.remove("$schema");
    s
}
pub fn request_schema(name: &str) -> Value {
    let mut s = crate::schemas::request();
    let mut defs = serde_json::Map::new();
    s["properties"]["operation"] = json!({"const":name});
    s["properties"]["input"] = hoist(arguments_schema(name), &mut defs);
    s["properties"]["config"] = hoist(
        if name == "describe_tools" {
            crate::schemas::generated::<Empty>()
        } else {
            crate::schemas::generated::<Config>()
        },
        &mut defs,
    );
    s["$defs"] = defs.into();
    s
}
pub fn response_schema(name: &str) -> Value {
    let mut s = crate::schemas::product();
    let mut defs = serde_json::Map::new();
    let normal = hoist(
        if name == "describe_tools" {
            json!({"type":"object","properties":{"tools":{"const":descriptions()}},"required":["tools"],"additionalProperties":false})
        } else {
            crate::schemas::generated::<CodeResult>()
        },
        &mut defs,
    );
    let error = hoist(
        crate::schemas::generated::<OperationErrorResult>(),
        &mut defs,
    );
    let partial = hoist(crate::schemas::generated::<PartialResult>(), &mut defs);
    s["properties"]["result"] = json!({"oneOf":[normal,error,partial]});
    s["$defs"] = defs.into();
    s
}
