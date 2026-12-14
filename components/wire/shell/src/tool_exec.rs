//! Shell tool wire shapes. No directory probes, process execution or capture I/O.
use serde::{Serialize,Deserialize};
use serde_json::{Value,json};
use std::path::PathBuf;
use crate::validation::{Invalid,Validate};
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arguments {#[schemars(length(min=1), pattern("^[^\\u0000]+$"))] pub command:String,#[schemars(schema_with="absolute_path_schema")] pub cwd:Option<PathBuf>,#[serde(default)] #[schemars(range(min=0,max=3600))] pub timeout_seconds:u64,#[schemars(range(min=1,max=1_048_576))] pub max_output_bytes:usize}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {#[serde(default)] pub shell_output: ShellOutputMode,#[serde(default)] #[schemars(schema_with="optional_absolute_path_schema")] pub default_cwd:Option<PathBuf>,#[serde(default)] #[schemars(schema_with="optional_absolute_path_schema")] pub capture_directory:Option<PathBuf>}
/// Publication policy, applied only when shell.output is selected.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum ShellOutputMode { #[default] Sampled, Full }
/// Checked exec invocation. Private fields keep admitted structural invariants intact.
#[derive(Debug,Serialize)]
#[serde(transparent)]
pub struct Request(crate::component::Request<Arguments,Config>);
impl Request {
 pub fn as_inner(&self)->&crate::component::Request<Arguments,Config> { &self.0 }
 pub fn into_inner(self)->crate::component::Request<Arguments,Config> { self.0 }
}
impl<'de> Deserialize<'de> for Request {
 fn deserialize<D:serde::Deserializer<'de>>(deserializer:D)->Result<Self,D::Error> {
  parse(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
 }
}
impl Validate for Request {
 fn validate(&self)->Result<(),Invalid> { Ok(()) }
}
pub fn parse(value:Value)->Result<Request,&'static str> {
    parse_detailed(value).map_err(|(code, _)| code)
}
/// Keep the stable wire code separate from the safe reason for the caller.
pub fn parse_detailed(value: Value) -> Result<Request, (&'static str, String)> {
    let bad_request = || ("invalid_request", "Invalid component request".to_owned());
    let bad_args = |message: &str| ("invalid_arguments", message.to_owned());
    let mut envelope: crate::component::Request<Value, Value> =
        serde_json::from_value(value).map_err(|_| bad_request())?;
    envelope.validate().map_err(|_| bad_request())?;
    if envelope.operation != "exec" { return Err(bad_request()); }
    let config: Config = serde_json::from_value(envelope.config).map_err(|_| bad_request())?;
    config.validate().map_err(|_| bad_request())?;
    if !envelope.input.is_object() { return Err(bad_args("Expected an object of exec arguments.")); }
    if envelope.input.get("cwd").is_none() {
        let cwd = config.default_cwd.as_ref().ok_or_else(|| bad_args("Missing required field cwd. Supply an absolute path."))?;
        envelope.input["cwd"] = json!(cwd);
    }
    let input = Arguments::deserialize(&envelope.input).map_err(|_| {
        if envelope.input.get("max_output_bytes").is_none() {
            return bad_args("Missing required field max_output_bytes. Supply an integer from 1 to 1048576 bytes per stream.");
        }
        let hint = mrc_discovery_protocol::tools::argument_hint(&envelope.input, &arguments_schema());
        bad_args(hint.as_deref().unwrap_or("Expected command and cwd strings and nonnegative integer limits."))
    })?;
    input.validate().map_err(|reason| bad_args(reason.0))?;
 Ok(Request(crate::component::Request { mailbox:None, protocol:envelope.protocol, version:envelope.version,
  trace_id:envelope.trace_id, operation:envelope.operation, input, config, request_id:envelope.request_id,
  output_targets:envelope.output_targets, result_delivery:envelope.result_delivery }))
}
impl Validate for Arguments {
 fn validate(&self)->Result<(),Invalid> {
    if self.command.is_empty() || self.command.contains('\0') {
        return Err(Invalid("command must be nonempty and contain no NUL."));
    }
    if self.cwd.as_ref().is_none_or(|p| !p.is_absolute() || p.as_os_str().as_encoded_bytes().contains(&0)) {
        return Err(Invalid("cwd must be an absolute path without NUL."));
    }
    if self.timeout_seconds > 3600 { return Err(Invalid("timeout_seconds must be between 0 and 3600.")); }
    if !(1..=1_048_576).contains(&self.max_output_bytes) {
        return Err(Invalid("max_output_bytes must be an integer from 1 to 1048576 bytes per stream."));
    }
    Ok(())
 }
}
impl Validate for Config {
 fn validate(&self)->Result<(),Invalid> {
 if self.default_cwd.as_ref().is_some_and(|p|!p.is_absolute()||p.as_os_str().as_encoded_bytes().contains(&0)){return Err(Invalid("invalid default cwd"));}
 if self.capture_directory.as_ref().is_some_and(|p|!p.is_absolute() || p.as_os_str().as_encoded_bytes().contains(&0)) {return Err(Invalid("invalid capture path shape"));}
 Ok(())
 }
}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
pub enum Encoding {
    #[serde(rename="utf-8")]
    Utf8,
    #[serde(rename="base64")]
    Base64,
}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Excerpt {pub encoding:Encoding,pub data:String,pub truncated:bool}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Retained {pub path:PathBuf,pub encoding:String,pub bytes_written:u64,pub write_error:Option<String>,pub complete:bool}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stream {pub excerpt:Excerpt,pub bytes_observed:u64,pub eof:bool,pub read_error:Option<String>,pub retained:Option<Retained>}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResultData {pub exit_code:Option<i32>,pub signal:Option<i32>,pub command_success:Option<bool>,pub process_settled:bool,pub stdout:Stream,pub stderr:Stream}
pub type Product=crate::component::Product<Value>;

fn absolute_path_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    serde_json::json!({"type":"string","pattern":"^/[^\\u0000]*$"}).try_into().expect("absolute path schema")
}
pub fn arguments_schema() -> Value { crate::schemas::generated::<Arguments>() }
pub fn configuration_schema(operation: &str) -> Value {
    if operation == "exec" { crate::schemas::generated::<Config>() }
    else { crate::schemas::generated::<super::auth::Empty>() }
}
pub fn request_schema(operation: &str) -> Value {
    let mut schema = crate::schemas::request();
    schema["properties"]["operation"] = serde_json::json!({"const":operation});
    schema["properties"]["input"] = if operation == "exec" { arguments_schema() }
        else { crate::schemas::generated::<super::auth::Empty>() };
    schema["properties"]["config"] = configuration_schema(operation);
    schema
}

pub const DESCRIPTION: &str = "Run one /bin/sh command as the executor user. Prefer dedicated file or Git patch tools for edits they support so changes have receipts. Supply absolute cwd and max_output_bytes per stream. Returns exit status and separate bounded stdout/stderr excerpts (UTF-8 or base64). timeout_seconds defaults to 0 for no timeout. No persistent shell or background jobs.";

// Output schemas describe deliberately owned wire results, not internal process state.
pub fn response_schema(operation: &str) -> Value {
    let error = json!({"type":"object","required":["code","message"],"additionalProperties":false,
        "properties":{"code":{"type":"string","pattern":"^[a-z][a-z0-9_]*$"},"message":{"type":"string"}}});
    let normal = if operation == "exec" { crate::schemas::generated::<ResultData>() } else { json!({"type":"object","additionalProperties":false,
        "required":["tools"],"properties":{"tools":{"type":"array","minItems":1,"maxItems":1,"items":{
            "type":"object","additionalProperties":false,"required":["version","name","description","parameters"],
            "properties":{"version":{"const":1},"name":{"const":"exec"},"description":{"const":DESCRIPTION},"parameters":{"const":arguments_schema()},
                "working_directory_config":{"const":"default_cwd"},"capture_directory":{"const":true}}}}}}) };
    let summary = json!({"type":"object","additionalProperties":false,"required":["recording_selected","recording_complete"],
        "properties":{"bytes_observed":{"type":"integer","minimum":0},"eof":{"type":"boolean"},
            "recording_selected":{"type":"boolean"},"recording_complete":{"type":"boolean"}}});
    let overflow = json!({"type":"object","additionalProperties":false,
        "required":["result_complete","omitted_payloads","operation_status"],"properties":{
        "result_complete":{"const":false},"omitted_payloads":{"const":["operation_result"]},
        "operation_status":{"enum":["completed","failed","cancelled","limit"]},"operation_error":error,
        "exit_code":{"type":["integer","null"]},"signal":{"type":["integer","null"]},
        "command_success":{"type":["boolean","null"]},"process_settled":{"type":"boolean"},
        "capture_files_created":{"type":"integer","minimum":0,"maximum":2},"stdout":summary,"stderr":summary}});
    let setup = json!({"type":"object","additionalProperties":false,"required":["capture_setup"],"properties":{
        "capture_setup":{"type":"object","additionalProperties":false,"required":["created_files"],"properties":{
            "created_files":{"type":"array","maxItems":2,"items":{"type":"string"}}}}}});
    let results = if operation == "exec" { json!({"oneOf":[normal,setup,overflow]}) }
        else { json!({"oneOf":[normal,overflow]}) };
    let mut results=results;
    for variant in results["oneOf"].as_array_mut().expect("result variants") {
        if variant["properties"]["result_complete"].is_null() {variant["properties"]["result_complete"]=json!({"type":"boolean"});}
        variant["properties"]["error"] = error.clone();
        variant["properties"]["operation_status"] = json!({"enum":["completed","failed","cancelled","limit"]});
        variant["properties"]["settlement"] = json!({"const":"uncertain"});
    }
    results["oneOf"].as_array_mut().expect("result variants").push(json!({
        "type":"object","additionalProperties":false,
        "required":["result_complete","operation_status","error"],
        "properties":{"result_complete":{"const":false},
            "operation_status":{"const":"failed"},"error":error}
    }));
    let mut product = crate::schemas::product();
    product["properties"]["result"] = results;
    product
}

fn optional_absolute_path_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    json!({"anyOf":[absolute_path_schema(generator),{"type":"null"}]}).try_into().expect("optional absolute path schema")
}

/// Selected `shell.output` facts. Offsets count original pipe bytes, not JSON bytes.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="event", rename_all="snake_case", deny_unknown_fields)]
pub enum ShellOutput {
    Chunk { request_id:String, stream:PipeStream, offset:u64, encoding:Encoding, data:String },
    Omitted { request_id:String, stream:PipeStream, offset:u64, bytes:u64, lines:u64 },
    End { request_id:String, stream:PipeStream, bytes_observed:u64, eof:bool },
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum PipeStream { Stdout, Stderr }
