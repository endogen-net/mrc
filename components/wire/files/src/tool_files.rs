//! Filesystem tool contracts. Filesystem effects and patch planning belong to the tool.
use crate::{validation::{Invalid, Validate}, component, tools::Description};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const COMPONENT: &str = "mrc-tool-files";
pub const MAX_REQUEST: usize = 16 * 1024 * 1024;
pub const MAX_RESPONSE: usize = 4 * 1024 * 1024;
pub const MAX_FILE: usize = 2 * 1024 * 1024;
pub const MAX_READ_BYTES: usize = 16 * 1024;
pub const MAX_READ_LINES: usize = 200;
pub const MAX_PATCH: usize = 256 * 1024;
pub const MAX_PATCH_FILES: usize = 16;
pub const MAX_HUNKS: usize = 128;
pub const MAX_COMBINED: usize = 16 * 1024 * 1024;
pub const MAX_RESULTS: usize = 100;
pub const MAX_DEPTH: usize = 20;
pub const MAX_VISITS: usize = 20_000;
pub const MAX_SEARCH_FILE: usize = 1024 * 1024;
pub const MAX_SEARCH_LINE: usize = 4096;
pub const MAX_SEARCH_CONTEXT_BYTES: usize = 256 * 1024;
pub const MAX_SEARCH_ROOTS: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FilePath(pub String);
impl JsonSchema for FilePath {
    fn schema_name() -> std::borrow::Cow<'static, str> { "FilePath".into() }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        json!({"type":"string","description":"Executor path relative to cwd or absolute. Only leading ~ or ~/ expands using HOME.","minLength":1,"maxLength":4096,"x-max-utf8-bytes":4096,"pattern":r"^[^\u0000-\u001f\u007f]+$"}).try_into().unwrap()
    }
}

impl TryFrom<String> for FilePath {
    type Error = Invalid;
    fn try_from(s: String) -> Result<Self, Invalid> {
        if s.is_empty() || s.len() > 4096 || s.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}') {
            return Err(Invalid("invalid filesystem path"));
        }
        Ok(Self(s))
    }
}
impl From<FilePath> for String { fn from(p: FilePath) -> Self { p.0 } }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hash(pub String);
impl JsonSchema for Hash {
    fn schema_name() -> std::borrow::Cow<'static, str> { "Sha256".into() }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        json!({"type":"string","pattern":"^[0-9a-f]{64}$"}).try_into().unwrap()
    }
}

impl TryFrom<String> for Hash {
    type Error = Invalid;
    fn try_from(s: String) -> Result<Self, Invalid> {
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(Invalid("invalid SHA-256 hash"));
        }
        Ok(Self(s))
    }
}
impl From<Hash> for String { fn from(h: Hash) -> Self { h.0 } }

// Hash and path semantics belong to this family of tools. Supply the location
// only after the operation has rejected its input, without echoing that input.
pub(crate) fn rejection(input: &Value, schema: Value, cause: Invalid) -> String {
    if let Some(hint) = crate::tools::argument_hint(input, &schema) { return hint; }
    fn bad_hash(value: &Value) -> bool {
        value.as_str().is_some_and(|s| Hash::try_from(s.to_owned()).is_err())
    }
    let format = "must contain 64 lowercase hexadecimal characters.";
    if bad_hash(&input["expected_sha256"]) {
        return format!("expected_sha256 {format}");
    }
    if let Some(items) = input["expected"].as_array() {
        if let Some(i) = items.iter().position(|v| bad_hash(&v["sha256"])) {
            return format!("expected[{i}].sha256 {format}");
        }
    }
    for key in ["path", "patch_path", "cwd"] {
        if let Some(path) = input[key].as_str() {
            if FilePath::try_from(path.to_owned()).is_err() {
                return format!("{key} must be a nonempty path without control characters, up to 4096 UTF-8 bytes.");
            }
        }
    }
    cause.to_string()
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Explicit execution-host directory for relative paths; not a sandbox root.
    #[schemars(schema_with = "cwd_schema")]
    pub cwd: FilePath,
}
fn cwd_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    json!({"type":"string","minLength":1,"maxLength":4096,"x-max-utf8-bytes":4096,"pattern":"^/[^\\u0000-\\u001f\\u007f]*$"}).try_into().unwrap()
}
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
fn first_line() -> usize { 1 }
fn read_lines() -> usize { MAX_READ_LINES }
fn results() -> usize { MAX_RESULTS }
fn yes() -> bool { true }
fn glob_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    json!({"type":"string","minLength":1,"maxLength":1024,"x-max-utf8-bytes":1024,
        "pattern":r"^[^\u0000-\u001f\u007f\\]+$",
        "not":{"pattern":r"(^/|/$|//|(^|/)\.{1,2}(/|$))"}}).try_into().unwrap()
}
fn globs_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
    json!({"type":"array","maxItems":32,"items":glob_schema(g)}).try_into().unwrap()
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadInput {
    pub path: FilePath,
    #[serde(default = "first_line")]
    #[schemars(range(min = 1, max = 2147483647))]
    pub offset: usize,
    #[serde(default = "read_lines")]
    #[schemars(range(min = 1, max = MAX_READ_LINES))]
    pub limit: usize,
}
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TailInput {
    pub path: FilePath,
    #[serde(default = "read_lines")]
    #[schemars(range(min = 1, max = MAX_READ_LINES))]
    pub limit: usize,
    #[serde(default = "tail_bytes")]
    #[schemars(range(min = 1, max = 65536))]
    pub max_bytes: usize,
}
fn tail_bytes() -> usize { 16384 }
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteMode { #[default] Create, Replace }
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteInput {
    pub path: FilePath,
    #[schemars(extend("x-max-utf8-bytes" = MAX_FILE))]
    pub content: String,
    #[serde(default)]
    pub mode: WriteMode,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub expected_sha256: Option<Hash>,
}
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditInput {
    pub path: FilePath,
    #[schemars(length(min = 1), extend("x-max-utf8-bytes" = MAX_FILE))]
    pub old_text: String,
    #[schemars(extend("x-max-utf8-bytes" = MAX_FILE))]
    pub new_text: String,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub expected_sha256: Option<Hash>,
}
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Expected { pub path: FilePath, pub sha256: Hash }
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchInput {
    #[schemars(length(min = 1), extend("x-max-utf8-bytes" = MAX_PATCH))]
    pub input: String,
    #[serde(default)]
    #[schemars(length(max = MAX_PATCH_FILES))]
    pub expected: Vec<Expected>,
}
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListInput {
    pub path: FilePath,
    #[serde(default)]
    #[schemars(range(max = MAX_DEPTH))]
    pub depth: usize,
    #[serde(default = "results")]
    #[schemars(range(min = 1, max = MAX_RESULTS))]
    pub limit: usize,
    #[serde(default = "yes")]
    pub include_hidden: bool,
    #[serde(default)]
    pub detailed: bool,
}
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindInput {
    pub path: FilePath,
    #[schemars(schema_with = "glob_schema")]
    pub pattern: String,
    #[serde(default = "results")]
    #[schemars(range(min = 1, max = MAX_RESULTS))]
    pub limit: usize,
    #[serde(default = "yes")]
    pub include_hidden: bool,
    #[serde(default)]
    pub include_directories: bool,
    #[serde(default)]
    pub detailed: bool,
}
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode { #[default] Literal, Regex }
#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchResultMode { #[default] Matches, Files }
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    /// A regular file or directory. Explicit files use basename glob filtering.
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub path: Option<FilePath>,
    #[serde(default)]
    #[schemars(length(max = MAX_SEARCH_ROOTS))]
    pub paths: Vec<FilePath>,
    #[serde(default)]
    pub mode: SearchMode,
    /// Matches (default) returns occurrences; files returns each matching path once, without excerpts.
    #[serde(default)]
    pub result_mode: SearchResultMode,
    #[serde(default)]
    #[schemars(range(max = 20))]
    pub before_context: usize,
    #[serde(default)]
    #[schemars(range(max = 20))]
    pub after_context: usize,
    #[schemars(length(min = 1), pattern(r"^[^\n\r\u0000]+$"), extend("x-max-utf8-bytes" = 1024))]
    pub query: String,
    #[serde(default = "yes")]
    pub case_sensitive: bool,
    #[serde(default)]
    #[schemars(schema_with = "globs_schema")]
    pub include: Vec<String>,
    #[serde(default)]
    #[schemars(schema_with = "globs_schema")]
    pub exclude: Vec<String>,
    #[serde(default = "results")]
    #[schemars(range(min = 1, max = MAX_RESULTS))]
    pub limit: usize,
    #[serde(default = "yes")]
    pub include_hidden: bool,
}
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InfoInput {
    pub path: FilePath,
    #[serde(default)]
    pub follow_symlinks: bool,
}

pub enum Operation {
    Describe, InvalidArguments(Invalid, String), Read(ReadInput), Tail(TailInput), Write(WriteInput), Edit(EditInput), Patch(PatchInput),
    List(ListInput), Find(FindInput), Search(SearchInput), Info(InfoInput),
}
pub struct Request {
    pub trace_id: crate::TraceId,
    pub request_id: Option<String>,
    pub output_targets: Vec<crate::output::Target>, pub result_delivery: crate::output::ResultDelivery,
    pub operation: Operation,
    pub config: Option<Config>,
}
fn decode<'de, T: serde::de::DeserializeOwned>(v: impl serde::Deserializer<'de>) -> Result<T, Invalid> {
    T::deserialize(v).map_err(|_| Invalid("invalid filesystem tool shape"))
}
fn bound(n: usize, max: usize) -> Result<(), Invalid> {
    if n == 0 || n > max { Err(Invalid("filesystem bound exceeded")) } else { Ok(()) }
}
pub fn validate_glob(s: &str) -> Result<(), Invalid> {
    // A deliberately small glob dialect: *, ?, **. No implicit normalization.
    if s.is_empty() || s.len() > 1024 || s.starts_with('/')
        || s.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}' || c == '\\')
        || s.split('/').any(|part| part == ".." || part == "." || part.is_empty())
    { return Err(Invalid("invalid relative glob")); }
    Ok(())
}
impl Request {
    /// Strict structural validation for callers checking request conformance.
    pub fn parse(v: Value) -> Result<Self, Invalid> {
        let request = Self::parse_invocation(v)?;
        if let Operation::InvalidArguments(error, _) = &request.operation { return Err(*error); }
        Ok(request)
    }
    /// Reject invalid envelopes/configuration, but retain correctable tool
    /// argument errors as an explicit operation outcome. No effects have run.
    pub fn parse_invocation(v: Value) -> Result<Self, Invalid> {
        let e: component::Request<Value, Value> = decode(v)?;
        e.validate()?;
        let (operation, config) = if e.operation == "describe_tools" {
            decode::<Empty>(e.input)?;
            decode::<Empty>(e.config)?;
            (Operation::Describe, None)
        } else {
            if !NAMES.contains(&e.operation.as_str()) { return Err(Invalid("unsupported filesystem tool operation")); }
            let config: Config = decode(e.config)?;
            if !config.cwd.0.starts_with('/') { return Err(Invalid("absolute cwd required")); }
            let operation = parse_operation(&e.operation, &e.input).unwrap_or_else(|cause| {
                let message = rejection(&e.input, arguments_schema(&e.operation), cause);
                Operation::InvalidArguments(cause, message)
            });
            (operation, Some(config))
        };
        Ok(Self { trace_id: e.trace_id, request_id: e.request_id, output_targets:e.output_targets, result_delivery:e.result_delivery, operation, config })
    }
}
fn parse_operation(name: &str, input: &Value) -> Result<Operation, Invalid> {
    let op = match name {
        "read" => {
            let a: ReadInput = decode(input)?;
            bound(a.offset, 2147483647)?; bound(a.limit, MAX_READ_LINES)?;
            Operation::Read(a)
        },
        "read_tail" => {
            let a: TailInput = decode(input)?;
            bound(a.limit, MAX_READ_LINES)?; bound(a.max_bytes, 65536)?;
            Operation::Tail(a)
        },
        "write" => {
            let a: WriteInput = decode(input)?;
            if a.content.len() > MAX_FILE { return Err(Invalid("content exceeds the write byte limit")); }
            match (&a.mode, a.expected_sha256.is_some()) {
                (WriteMode::Replace, false) => return Err(Invalid("mode replace requires expected_sha256")),
                (WriteMode::Create, true) => return Err(Invalid("omit expected_sha256 in create mode")),
                _ => {}
            }
            Operation::Write(a)
        },
        "edit" => {
            let a: EditInput = decode(input)?;
            bound(a.old_text.len(), MAX_FILE)?;
            if a.new_text.len() > MAX_FILE { return Err(Invalid("edit exceeds bound")); }
            Operation::Edit(a)
        },
        "apply_patch" => {
            let a: PatchInput = decode(input)?;
            bound(a.input.len(), MAX_PATCH)?;
            if a.expected.len() > MAX_PATCH_FILES { return Err(Invalid("too many patch preconditions")); }
            let mut paths = std::collections::HashSet::new();
            if a.expected.iter().any(|x| !paths.insert(&x.path.0)) { return Err(Invalid("duplicate precondition")); }
            Operation::Patch(a)
        },
        "list_dir" => {
            let a: ListInput = decode(input)?;
            bound(a.limit, MAX_RESULTS)?;
            if a.depth > MAX_DEPTH { return Err(Invalid("invalid listing depth")); }
            Operation::List(a)
        },
        "find_files" => {
            let a: FindInput = decode(input)?;
            bound(a.limit, MAX_RESULTS)?; validate_glob(&a.pattern)?;
            Operation::Find(a)
        },
        "search_text" => {
            let a: SearchInput = decode(input)?;
            bound(a.limit, MAX_RESULTS)?; bound(a.query.len(), 1024)?;
            if a.path.is_some() == !a.paths.is_empty() || a.paths.len() > MAX_SEARCH_ROOTS
                || a.before_context > 20 || a.after_context > 20 {
                return Err(Invalid("provide exactly one of path or nonempty paths; context bound is 20"));
            }
            if a.query.contains(['\n','\r','\0']) || a.include.len() > 32 || a.exclude.len() > 32 {
                return Err(Invalid("invalid line search"));
            }
            if matches!(a.result_mode, SearchResultMode::Files) && (a.before_context != 0 || a.after_context != 0) {
                return Err(Invalid("context requires result_mode matches"));
            }
            for pattern in a.include.iter().chain(&a.exclude) { validate_glob(pattern)?; }
            Operation::Search(a)
        },
        "file_info" => Operation::Info(decode(input)?),
        _ => unreachable!("admitted filesystem tool operation"),
    };
    Ok(op)
}

pub const NAMES: [&str; 9] = ["read", "read_tail", "write", "edit", "apply_patch", "list_dir", "find_files", "search_text", "file_info"];
pub fn description(name: &str) -> &'static str {
    match name {
        "read" => "Read strict UTF-8 text with a whole-file SHA-256 hash, at most 200 complete lines and 16384 bytes. Offset is one-based; continue with next_offset. File limit: 2 MiB. Relative paths use configured cwd.",
        "read_tail" => "Read the last bounded lines/bytes of a regular UTF-8 file, including large logs. No follow mode. Returns zero-based byte range and observed size, not a whole-file hash. A byte-limited leading line may be partial and is labelled.",
        "write" => "Create a UTF-8 file, or replace with expected_sha256. Parents must exist. Publication is atomic per file; final symlinks and hard-linked targets are rejected. File limit: 2 MiB.",
        "edit" => "Replace exactly one exact text occurrence. Reject absent or ambiguous matches and stale expected_sha256. Preserve all other bytes; no fuzzy matching.",
        "apply_patch" => "Apply MRC edits (use git_apply for a supplied Git diff). Format mrc-text-patch/1 from *** Begin Patch to *** End Patch (LF, no trailing newline). Add/Update/Delete File and Move to. Every @@ hunk needs a + or - line. Keep identifying context in that same hunk. Context and removed lines together must match exactly once after the previous hunk. To skip to a unique line, use @@ followed by a space and that exact line, then match below it. Pure insertions need an anchor or *** End of File. Deletes require expected hashes. Preflight all files, publish atomically per file, report partial effects. Max 16 files, 128 hunks, 256 KiB.",
        "list_dir" => "List sorted relative paths and kinds. Set detailed=true for absolute paths and metadata. Depth 0 lists direct children. No symlink traversal. Max depth 20, 100 results, 20000 visits. Reports skips and truncation.",
        "find_files" => "Find relative paths and kinds with *, ? and ** globs. Patterns without / match basenames. Set detailed=true for absolute paths and metadata. No symlink traversal. Max depth 20, 100 results, 20000 visits.",
        "search_text" => "UTF-8 literal (default) or Rust-regex line search. Provide path or up to 16 paths; shared traversal/result limits, deduplicated canonical file paths. result_mode files returns each matching path once without excerpts; default matches returns occurrences with optional before_context/after_context up to 20 lines and a shared 256 KiB context budget. Exclude globs prune matching directories and their subtrees (e.g. target or **/target/**); includes filter files only. No gitignore processing. Explicit files use basename glob filtering. Columns are one-based Unicode scalar positions. Max 100 results, 1 MiB/file, 4096-byte excerpts, 20000 visited entries; intentional exclusions, skipped files and truncation are reported.",
        "file_info" => "Inspect filesystem metadata without reading content. Follow symlinks only when explicitly requested; report the link and target separately.",
        _ => unreachable!("known file tool"),
    }
}
pub fn arguments_schema(name: &str) -> Value {
    match name {
        "describe_tools" => crate::schemas::generated::<Empty>(),
        "read" => crate::schemas::generated::<ReadInput>(),
        "read_tail" => crate::schemas::generated::<TailInput>(),
        "write" => {
            let mut s = crate::schemas::generated::<WriteInput>();
            s["allOf"] = json!([{"if":{"properties":{"mode":{"const":"replace"}},"required":["mode"]},
                "then":{"required":["expected_sha256"]},"else":{"not":{"required":["expected_sha256"]}}}]); s
        },
        "edit" => crate::schemas::generated::<EditInput>(),
        "apply_patch" => crate::schemas::generated::<PatchInput>(),
        "list_dir" => crate::schemas::generated::<ListInput>(),
        "find_files" => crate::schemas::generated::<FindInput>(),
        "search_text" => {
            let mut s = crate::schemas::generated::<SearchInput>();
            s["oneOf"] = json!([
                {"required":["path"],"properties":{"paths":{"maxItems":0}}},
                {"required":["paths"],"properties":{"paths":{"minItems":1}},"not":{"required":["path"]}}
            ]);
            s["allOf"] = json!([{"if":{"properties":{"result_mode":{"const":"files"}},"required":["result_mode"]},
                "then":{"properties":{"before_context":{"const":0},"after_context":{"const":0}}}}]); s
        },
        "file_info" => crate::schemas::generated::<InfoInput>(),
        _ => unreachable!("known file tool"),
    }
}
pub fn descriptions() -> Vec<Description> {
    NAMES.iter().map(|name| Description { version: 1, name: (*name).into(),
        description: description(name).into(), parameters: arguments_schema(name), capture_directory: false, working_directory_config: Some("cwd".into()), host_session_config: None, runtime_target: None }).collect()
}
pub fn request_schema(name: &str) -> Value {
    let mut schema = crate::schemas::request();
    let input = arguments_schema(name);
    let config = if name == "describe_tools" { crate::schemas::generated::<Empty>() } else { crate::schemas::generated::<Config>() };
    // JSON Schema references resolve at the document root, including nested inputs.
    let mut defs = serde_json::Map::new();
    schema["properties"]["input"] = hoist(input, &mut defs);
    schema["properties"]["config"] = hoist(config, &mut defs);
    schema["properties"]["operation"] = json!({"const": name});
    schema["$defs"] = Value::Object(defs);
    schema
}
fn hoist(mut schema: Value, defs: &mut serde_json::Map<String,Value>) -> Value {
    if let Some(local) = schema.as_object_mut().unwrap().remove("$defs") {
        defs.extend(local.as_object().unwrap().clone());
    }
    schema.as_object_mut().unwrap().remove("$schema");
    schema
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind { File, Directory, Symlink, Other }
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileMeta {
    pub kind: FileKind, pub bytes: u64, pub mode: u32, pub links: u64, pub modified_ms: i64,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadResult {
    pub path: String, pub sha256: String, pub bytes: usize, pub content: String,
    pub total_lines: usize, pub offset: usize, pub lines_returned: usize,
    pub eof: bool, pub next_offset: Option<usize>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TailResult {
    pub path: String,
    pub content: String,
    pub observed_file_bytes: u64,
    pub start_byte: u64,
    pub end_byte: u64,
    pub lines_returned: usize,
    pub prefix_omitted: bool,
    pub leading_line_partial: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind { Created, Replaced, Deleted }
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileMove {pub from:String,pub to:String}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    pub path: String, pub operation: EffectKind, pub previous_sha256: Option<String>,
    pub sha256: Option<String>, pub bytes: Option<usize>,
}
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MutationResult {
    /// Only complete destination-create and source-delete pairs. Each publication
    /// keeps its own disposition in applied / unapplied.
    #[serde(default,skip_serializing_if="Vec::is_empty")] pub moves:Vec<FileMove>,
    pub applied: Vec<Effect>, pub unapplied: Vec<Effect>, pub durability_unconfirmed: Vec<String>,
    pub cleanup_pending: Vec<String>, pub unchanged: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Entry { pub path: String, pub relative_path: String, pub metadata: FileMeta }
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompactEntry { pub relative_path: String, pub kind: FileKind }
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ListingEntries {
    Compact(Vec<CompactEntry>),
    Detailed(Vec<Entry>),
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Match {
    pub path: String, pub line: usize, pub column: usize, pub line_text: String, pub line_truncated: bool,
}
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scan {
    pub visited: usize, pub truncated: bool, pub skipped: std::collections::BTreeMap<String,usize>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Listing { pub root: String, pub entries: ListingEntries, pub scan: Scan }
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchResult {
    pub roots: Vec<String>, pub matches: Vec<Match>, pub context: Vec<ContextRegion>,
    #[serde(default)]
    pub files: Vec<String>,
    pub files_searched: usize, pub scan: Scan,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextRegion { pub path: String, pub start_line: usize, pub lines: Vec<ContextLine> }
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextLine { pub text: String, pub truncated: bool }
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InfoResult {
    pub path: String, pub metadata: FileMeta, pub symlink_target: Option<String>,
    pub target: Option<FileMeta>, pub target_error: Option<crate::message::ErrorCode>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PartialResult {
    #[schemars(extend("const" = false))]
    pub result_complete: bool,
    pub effects: MutationResult,
}
/// Fully delivered rejection of a filesystem operation. No mutations were
/// applied; original input remains available to the model for correction.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OperationErrorResult {
    #[schemars(extend("const" = true))]
    pub is_error: bool,
    pub error: crate::tools::OperationError,
    pub effects: MutationResult,
}
pub fn response_schema(name: &str) -> Value {
    let mut schema = crate::schemas::product();
    let normal = match name {
        "describe_tools" => json!({"type":"object","properties":{"tools":{"const":descriptions()}},"required":["tools"],"additionalProperties":false}),
        "read" => crate::schemas::generated::<ReadResult>(),
        "read_tail" => crate::schemas::generated::<TailResult>(),
        "write" | "edit" | "apply_patch" => crate::schemas::generated::<MutationResult>(),
        "list_dir" | "find_files" => crate::schemas::generated::<Listing>(),
        "search_text" => crate::schemas::generated::<SearchResult>(),
        "file_info" => crate::schemas::generated::<InfoResult>(),
        _ => unreachable!("known file tool"),
    };
    let mut defs = serde_json::Map::new();
    let normal = hoist(normal, &mut defs);
    let partial = hoist(crate::schemas::generated::<PartialResult>(), &mut defs);
    let rejection = hoist(crate::schemas::generated::<OperationErrorResult>(), &mut defs);
    schema["properties"]["result"] = json!({"oneOf":[normal,rejection,partial]});
    schema["$defs"] = Value::Object(defs);
    schema
}
