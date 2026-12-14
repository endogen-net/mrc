//! Read-only Git and separately selected patch writer contracts. Git execution and porcelain decoding belong to the tool.
use crate::{validation::{Invalid, Validate}, tools::Description};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub const COMPONENT: &str = "mrc-tool-git";
pub const WRITER: &str = "mrc-tool-git-apply";
pub const MAX_REQUEST: usize = 1024 * 1024;
pub const MAX_RESPONSE: usize = 4 * 1024 * 1024;
pub const MAX_OUTPUT: usize = 256 * 1024;
pub const CLEANUP_SECONDS: u64 = 2;
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[schemars(transform = absolute_directory)]
    pub cwd: super::tool_files::FilePath,
    #[serde(default = "git_binary")]
    pub git_binary: String,
    #[serde(default = "timeout")]
    #[schemars(range(min = 1, max = 300))]
    pub timeout_seconds: u64,
}
fn git_binary() -> String {"/usr/bin/git".into()}
fn timeout() -> u64 {30}
fn limit() -> usize {100}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusInput {
    #[schemars(transform = absolute_directory)]
    pub cwd: Option<super::tool_files::FilePath>,
    #[serde(default)] #[schemars(length(max = 32))] pub paths: Vec<String>,
    #[serde(default = "limit")] #[schemars(range(min = 1, max = 100))] pub limit: usize,
}
#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffMode {#[default] Patch, Summary, WhitespaceCheck}
#[derive(Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffScope {#[default] Worktree, Staged, Revisions}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffInput {
    #[schemars(transform = absolute_directory)]
    pub cwd: Option<super::tool_files::FilePath>,
    #[serde(default)] pub mode: DiffMode,
    #[serde(default)] pub scope: DiffScope,
    pub base: Option<String>, pub head: Option<String>,
    #[serde(default)] #[schemars(length(max = 32))] pub paths: Vec<String>,
}
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogInput {
    #[schemars(transform = absolute_directory)]
    pub cwd: Option<super::tool_files::FilePath>,
    pub revision: Option<String>,
    #[serde(default)] #[schemars(length(max = 32))] pub paths: Vec<String>,
    #[serde(default = "limit")] #[schemars(range(min = 1, max = 100))] pub limit: usize,
}
#[derive(Copy, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApplyMode {Check, Apply}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyInput {
    /// Repository root. Defaults to the configured directory.
    #[schemars(transform = absolute_directory)]
    pub cwd: Option<super::tool_files::FilePath>,
    /// Absolute path of the supplied Git patch on the executor.
    pub patch_path: super::tool_files::FilePath,
    pub mode: ApplyMode,
    pub expected_sha256: Option<super::tool_files::Hash>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyReport {
    pub mode: ApplyMode, pub root: String, pub patch_sha256: String,
    pub paths: Vec<DiffEntry>, pub exit_code: i32, pub stderr: Bytes,
    pub effects_uncertain: bool, pub is_error: bool,
}

pub enum Operation {Describe, WriterDescribe, Apply(ApplyInput, Option<String>), InvalidArguments(Invalid, String), Status(StatusInput), Diff(DiffInput), Log(LogInput)}
pub struct Request {
    pub trace_id: crate::TraceId, pub request_id: Option<String>, pub operation: Operation,
    pub config: Option<Config>, pub output_targets: Vec<crate::output::Target>,
    pub result_delivery: crate::output::ResultDelivery,
}
fn paths(values: &[String]) -> Result<(), Invalid> {
    if values.len() > 32 || values.iter().any(|p| p.is_empty() || p.len() > 4096 || p.contains('\0')) {
        return Err(Invalid("invalid literal path selection"));
    } Ok(())
}
fn revision(value: &str) -> Result<(), Invalid> {
    if value.is_empty() || value.len() > 1024 || value.starts_with('-') || value.bytes().any(|b| b <= 32 || b == 127) {
        return Err(Invalid("invalid revision selection"));
    } Ok(())
}
fn cwd(value: &Option<super::tool_files::FilePath>) -> Result<(), Invalid> {
    if let Some(path) = value {super::invocation::absolute(&path.0)?;} Ok(())
}
fn page(n: usize) -> Result<(), Invalid> {if !(1..=100).contains(&n) {Err(Invalid("page limit is 1 through 100"))} else {Ok(())}}
fn decode<'de, T: serde::de::DeserializeOwned>(v: impl serde::Deserializer<'de>) -> Result<T, Invalid> {
    T::deserialize(v).map_err(|_| Invalid("invalid Git tool shape"))
}
fn operation(name: &str, input: &Value, capture:Option<String>) -> Result<Operation, Invalid> {
    Ok(match name {
        "git_apply" => {
            let a:ApplyInput=decode(input)?;
            cwd(&a.cwd)?;
            super::invocation::absolute(&a.patch_path.0)?;
            Operation::Apply(a, capture)
        },
        "git_status" => {let a: StatusInput = decode(input)?; paths(&a.paths)?; cwd(&a.cwd)?; page(a.limit)?; Operation::Status(a)},
        "git_diff" => {
            let a: DiffInput = decode(input)?; paths(&a.paths)?; cwd(&a.cwd)?;
            match a.scope {
                DiffScope::Revisions => {
                    revision(a.base.as_deref().ok_or(Invalid("revision diff requires base"))?)?;
                    if let Some(head) = &a.head {revision(head)?;}
                },
                _ if a.base.is_some() || a.head.is_some() => return Err(Invalid("base/head require revisions scope")),
                _ => (),
            } Operation::Diff(a)
        },
        "git_log" => {let a: LogInput = decode(input)?; paths(&a.paths)?; cwd(&a.cwd)?; page(a.limit)?;
            if let Some(r) = &a.revision {revision(r)?;} Operation::Log(a)},
        _ => return Err(Invalid("unknown Git operation")),
    })
}
impl Request {
    pub fn parse_invocation(v: Value) -> Result<Self, Invalid> {
        Self::parse_as(v,false)
    }
    pub fn parse_as(v:Value, writer:bool) -> Result<Self,Invalid> {
        let mut e: crate::component::Request<Value, Value> = decode(v)?; e.validate()?;
        let (operation, config) = if e.operation == "describe_tools" {
            decode::<Empty>(e.input)?; decode::<Empty>(e.config)?; (if writer {Operation::WriterDescribe} else {Operation::Describe}, None)
        } else {
            if !(if writer {e.operation=="git_apply"} else {NAMES.contains(&e.operation.as_str())}) {
                return Err(Invalid("unknown Git operation"));
            }
            let capture:Option<String> = if writer {
                e.config.as_object_mut().and_then(|o|o.remove("capture_directory")).map(decode).transpose()?
            } else {None};
            if let Some(path)=&capture {super::invocation::absolute(path)?;}
            let cfg: Config = decode(e.config)?;
            super::invocation::absolute(&cfg.cwd.0)?;
            super::invocation::absolute(&cfg.git_binary)?;
            if !(1..=300).contains(&cfg.timeout_seconds) {return Err(Invalid("invalid Git timeout"));}
            (operation(&e.operation, &e.input, capture).unwrap_or_else(|cause| {
                let message = super::tool_files::rejection(&e.input, arguments_schema(&e.operation), cause);
                Operation::InvalidArguments(cause, message)
            }), Some(cfg))
        };
        Ok(Self {trace_id:e.trace_id, request_id:e.request_id, operation, config,
            output_targets:e.output_targets, result_delivery:e.result_delivery})
    }
}
pub const NAMES: [&str; 3] = ["git_status", "git_diff", "git_log"];
// Git accepts absolute working directories only. Keep the FilePath bounds
// but never advertise filesystem-tool expansion or relative cwd resolution.
fn absolute_directory(schema: &mut schemars::Schema) {
    schema.insert("pattern".into(), json!(r"^/[^\u0000-\u001f\u007f]*$"));
    schema.insert("description".into(), json!("Absolute directory on the executor."));
}
pub fn arguments_schema(name: &str) -> Value {
    match name {
        "describe_tools" => crate::schemas::generated::<Empty>(),
        "git_apply" => crate::schemas::generated::<ApplyInput>(),
        "git_status" => crate::schemas::generated::<StatusInput>(),
        "git_diff" => {
            let mut schema = crate::schemas::generated::<DiffInput>();
            schema["allOf"] = json!([{
                "if":{"required":["scope"],"properties":{"scope":{"const":"revisions"}}},
                "then":{"required":["base"],"properties":{"base":{"type":"string","minLength":1}}},
                "else":{"properties":{"base":{"type":"null"},"head":{"type":"null"}}}
            }]);
            schema
        }
        "git_log" => crate::schemas::generated::<LogInput>(),
        _ => unreachable!(),
    }
}
pub fn descriptions() -> Vec<Description> {
    NAMES.iter().map(|name| Description {
        version:1, name:(*name).into(), parameters:arguments_schema(name),
        description: format!("{} Omit cwd for the configured directory. Returned paths are repository-root-relative.", match *name {
            "git_status" => "Read staged, unstaged, untracked and conflict status using Git porcelain. Bounded entries; literal path filters relative to the selected cwd. No index refresh writes; submodules are not inspected.",
            "git_diff" => "Read a patch, per-file added/deleted-line summary, or whitespace-check findings. Scope: worktree versus index (default), staged versus HEAD, or revisions (base required; optional head, otherwise worktree versus base). Renames reported as delete/add. No external diff/textconv, pager, or mutation.",
            "git_log" => "Read a bounded commit page (ID, parents, author name, timestamp, subject). Optional explicit revision or range and literal paths. No fetch, signatures, pager or mutation. Request a new revision range to continue.",
            _ => unreachable!(),
        }), capture_directory:false, working_directory_config:Some("cwd".into()), host_session_config:None, runtime_target:None,
    }).collect()
}
pub fn writer_descriptions() -> Vec<Description> {
    vec![Description {
        version:1, name:"git_apply".into(), parameters:arguments_schema("git_apply"),
        description:"Check or apply a supplied Git patch file (up to 16 MiB) at a worktree root. Use check for a dry run, then pass patch_sha256 as expected_sha256 to bind apply to the checked bytes. Git reports destination statistics. No staging, commit or retry. For direct text edits use apply_patch.".into(),
        capture_directory:true, working_directory_config:Some("cwd".into()), host_session_config:None, runtime_target:None,
    }]
}
pub fn configuration_schema(name:&str)->Value {
    if name=="describe_tools" {return crate::schemas::generated::<Empty>();}
    let mut schema=crate::schemas::generated::<Config>();
    if name=="git_apply" {schema["properties"]["capture_directory"]=json!({"type":"string","pattern":"^/"});}
    schema
}
pub fn request_schema(name: &str) -> Value {
    let mut s = crate::schemas::request();
    let mut defs = serde_json::Map::new();
    s["properties"]["operation"] = json!({"const":name});
    s["properties"]["input"] = hoist(arguments_schema(name), &mut defs);
    s["properties"]["config"] = hoist(configuration_schema(name), &mut defs);
    s["$defs"] = defs.into(); s
}
fn hoist(mut s: Value, defs: &mut serde_json::Map<String, Value>) -> Value {
    let obj = s.as_object_mut().unwrap();
    if let Some(local) = obj.remove("$defs") {defs.extend(local.as_object().unwrap().clone());}
    obj.remove("$schema"); s
}
/// Exact bytes: UTF-8 where possible, standard base64 otherwise. Never lossy filename conversion.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Bytes {Text(String), Encoded {base64: String}}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusEntry {pub index: String, pub worktree: String, pub path: Bytes, pub original_path: Option<Bytes>}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffEntry {pub path: Bytes, pub added: Option<u64>, pub deleted: Option<u64>, pub binary: bool}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Commit {pub id: String, pub parents: Vec<String>, pub author: Bytes, pub authored_at: String, pub subject: Bytes}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Data {
    Status {entries: Vec<StatusEntry>, truncated: bool},
    Patch {content: Bytes}, Summary {entries: Vec<DiffEntry>},
    WhitespaceCheck {findings: bool, content: Bytes},
    Log {commits: Vec<Commit>, has_more: bool},
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitResult {pub exit_code: i32, pub stderr: Bytes, pub data: Data}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OperationErrorResult {pub is_error: bool, pub error: crate::tools::OperationError, pub stderr: Option<Bytes>}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PartialResult {pub result_complete: bool}
pub fn response_schema(name:&str)->Value {response_schema_for(name,false)}
pub fn response_schema_for(name: &str,writer:bool) -> Value {
    let mut s = crate::schemas::product(); let mut defs = serde_json::Map::new();
    let normal = hoist(if name == "describe_tools" {json!({"type":"object","properties":{"tools":{"const":if writer {writer_descriptions()} else {descriptions()}}},"required":["tools"],"additionalProperties":false})}
        else if name=="git_apply" {crate::schemas::generated::<ApplyReport>()}
        else {crate::schemas::generated::<GitResult>()}, &mut defs);
    let error = hoist(crate::schemas::generated::<OperationErrorResult>(), &mut defs);
    let partial = hoist(crate::schemas::generated::<PartialResult>(), &mut defs);
    s["properties"]["result"] = json!({"oneOf":[normal,error,partial]}); s["$defs"] = defs.into(); s
}
