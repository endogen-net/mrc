//! Runtime invocation transport. No component semantics or runtime I/O.
use serde::{Deserialize, Serialize};
use schemars::JsonSchema;
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};
use crate::validation::{Invalid, Validate};
pub const REQUEST_BYTES: usize = 2 * 1024 * 1024;
pub const COMPONENT_BYTES: usize = 1024 * 1024;
pub const STDOUT_BYTES: usize = 16 * 1024 * 1024 + 1;
pub const REPLY_BYTES: usize = 23 * 1024 * 1024;
pub const IO_SECONDS: u64 = 5;
pub const CLEANUP_SECONDS: u64 = 3;
pub const VERSION: u8 = 3;
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub enum Protocol { #[serde(rename="mrc-runtime-gate")] Gate }
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Routes {
    /// Logical component target to absolute gate socket on the execution host.
    #[schemars(extend("x-mrc-sensitive"=true))]
    pub gate_sockets: BTreeMap<String, PathBuf>
}
pub fn target(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}
pub fn socket(p: &std::path::Path) -> Result<(), Invalid> {
    let s=p.to_str().ok_or(Invalid("UTF-8 socket path required"))?;
    super::invocation::absolute(s)?;
    if s.len()>107 { return Err(Invalid("socket path too long")); } Ok(())
}
impl Validate for Routes {
    fn validate(&self) -> Result<(), Invalid> {
        if self.gate_sockets.len()>128 {return Err(Invalid("too many routes"));}
        for (id,path) in &self.gate_sockets {if !target(id){return Err(Invalid("invalid target"));} socket(path)?;} Ok(())
    }
}
pub(crate) fn validate_timeout(seconds: Option<u64>) -> Result<(), Invalid> {
    if let Some(seconds) = seconds {
        if seconds == 0 || std::time::Instant::now().checked_add(std::time::Duration::from_secs(seconds)).is_none() {
            return Err(Invalid("Gate timeout must be positive and representable"));
        }
    }
    Ok(())
}
impl Config {
    /// Admission only: never silently substitute a service budget for the caller's.
    pub fn admit_timeout(&self, requested: Option<u64>) -> Result<(), Invalid> {
        validate_timeout(requested)?;
        if let Some(maximum) = self.max_timeout_seconds {
            if requested.is_none_or(|requested| requested > maximum) {
                return Err(Invalid("requested execution budget exceeds explicit Gate policy; supply a compatible timeout_seconds"));
            }
        }
        Ok(())
    }
}
/// Derived protected invocation binding. Never model-supplied or stored in tool_config.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Binding { pub adapter_binary: PathBuf, pub socket_path: PathBuf }
impl Validate for Binding {
    fn validate(&self) -> Result<(), Invalid> {
        super::invocation::absolute(self.adapter_binary.to_str().ok_or(Invalid("UTF-8 adapter path required"))?)?;
        socket(&self.socket_path)
    }
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol: Protocol, #[schemars(extend("const"=3))] pub version: u8,
    #[schemars(length(min=1,max=256))] pub id: String,
    #[schemars(length(min=1,max=128),regex(pattern="^[A-Za-z0-9_.-]+$"))] pub target: String,
    /// Optional caller execution budget; omission/null means no duration limit.
    #[serde(default, skip_serializing_if="Option::is_none")]
    #[schemars(range(min=1))] pub timeout_seconds: Option<u64>, pub request: crate::tools::Request,
}
impl Validate for Request {
    fn validate(&self) -> Result<(), Invalid> {
        if self.version!=VERSION || self.id.is_empty() || self.id.len()>256 || !target(&self.target) {return Err(Invalid("invalid gate request"));}
        validate_timeout(self.timeout_seconds)?;
        self.request.validate()?;
        if !self.request.input.is_object() || !self.request.config.is_object()
            || self.request.result_delivery!=crate::output::ResultDelivery::Stdout
            || serde_json::to_vec(&self.request).map_err(|_|Invalid("invalid request"))?.len()>COMPONENT_BYTES {
            return Err(Invalid("invalid component exchange"));
        } Ok(())
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Process {
    pub started: Option<bool>, pub settled: bool, pub exit_code: Option<i32>, pub signal: Option<i32>,
    pub stdout_eof: bool, pub stderr_eof: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    #[schemars(length(min=1,max=256))] pub code:String, pub effects_uncertain:bool,
    #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]
    pub report_id:Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub protocol:Protocol, #[schemars(extend("const"=3))] pub version:u8, #[schemars(length(min=1,max=256))] pub id:String,
    pub stdout_base64:String,
    #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]
    pub observed_reports:Option<crate::observation::ObservedReports>,
    pub process:Process,
    pub failure:Option<Failure>,
}
impl Reply {
    pub fn failed(id:String, code:&str, uncertain:bool) -> Self {
        Self {protocol:Protocol::Gate,version:VERSION,id,stdout_base64:String::new(),observed_reports:None,
            process:Process{started:if uncertain{None}else{Some(false)},..Process::default()},failure:Some(Failure{code:code.into(),effects_uncertain:uncertain,report_id:None})}
    }
}
impl Validate for Reply {
    fn validate(&self)->Result<(),Invalid> {
        use base64::Engine;
        if self.version!=VERSION || self.id.is_empty() || self.id.len()>256 {return Err(Invalid("invalid gate reply"));}
        if base64::engine::general_purpose::STANDARD.decode(&self.stdout_base64).map_err(|_|Invalid("invalid channel encoding"))?.len()>STDOUT_BYTES {return Err(Invalid("channel limit"));}
        if let Some(reports)=&self.observed_reports {reports.validate()?;}
        if let Some(id)=self.failure.as_ref().and_then(|f|f.report_id.as_deref()) {crate::report::uuid(id)?;}
        let p=&self.process;
        if p.exit_code.is_some() && p.signal.is_some() || p.settled != (p.exit_code.is_some() || p.signal.is_some())
            || p.settled && p.started!=Some(true) || self.failure.is_none() && !(p.settled && p.stdout_eof && p.stderr_eof && self.observed_reports.is_some())
            || p.started!=Some(true) && (p.stdout_eof || p.stderr_eof || !self.stdout_base64.is_empty())
            || self.failure.as_ref().is_some_and(|f|f.code.is_empty() || f.code.len()>256 || f.effects_uncertain!=(p.started!=Some(false))) {return Err(Invalid("inconsistent process facts"));}
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdapterRequest {pub socket_path:PathBuf, pub call:Request}
impl Validate for AdapterRequest {
    fn validate(&self)->Result<(),Invalid>{socket(&self.socket_path)?;self.call.validate()}
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    #[serde(default,skip_serializing_if="Option::is_none")] pub ssh:Option<super::ssh::Connection>,
    pub command:PathBuf,pub args:Vec<String>,pub cwd:Option<PathBuf>,
    /// Server-owned component configuration. Bound callers must send {}.
    /// No merging, caller overrides, or component operation interpretation.
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub config:Option<Value>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub socket_path:PathBuf, pub targets:BTreeMap<String,Endpoint>,
    /// Local-only provisioning interface. Never export this listener.
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub control_socket_path:Option<PathBuf>,
    #[schemars(range(min=1,max=32))] pub max_connections:usize,
    /// Optional administrator policy. Incompatible requests are rejected before dispatch, never clamped.
    #[serde(default,skip_serializing_if="Option::is_none")]
    #[schemars(range(min=1))] pub max_timeout_seconds:Option<u64>,
    #[serde(default)] pub exports:Vec<super::ssh::Export>,
}
impl Validate for Config {
    fn validate(&self)->Result<(),Invalid>{
        socket(&self.socket_path)?;
        if let Some(control)=&self.control_socket_path {socket(control)?;if control==&self.socket_path{return Err(Invalid("control and callback sockets must differ"));}}
        if !(1..=32).contains(&self.max_connections) || self.targets.len()>128 || self.exports.len()>16 {return Err(Invalid("invalid gate limits"));}
        validate_timeout(self.max_timeout_seconds)?;
        for (id,e) in &self.targets {
            if e.config.as_ref().is_some_and(|v| !v.is_object() || serde_json::to_vec(v).map_or(true,|b|b.len()>COMPONENT_BYTES)) {return Err(Invalid("invalid bound component config"));}
            if let Some(ssh)=&e.ssh {ssh.validate()?;}
            if !target(id){return Err(Invalid("invalid registered target"));}
            super::invocation::absolute(e.command.to_str().ok_or(Invalid("UTF-8 path required"))?)?;
            if let Some(cwd)=&e.cwd {super::invocation::absolute(cwd.to_str().ok_or(Invalid("UTF-8 cwd required"))?)?;}
            if e.args.iter().any(|a|a.contains('\0')) {return Err(Invalid("invalid arguments"));}
        }
        for e in &self.exports {e.validate()?;} Ok(())
    }
}
pub fn schema<T:JsonSchema>()->Value {crate::schemas::generated::<T>()}

/// Saved connectivity requirements. Connection is reused from Execute placement.
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Access {pub control_socket_path:PathBuf,pub targets:Vec<String>}
impl Validate for Access {
    fn validate(&self)->Result<(),Invalid>{
        socket(&self.control_socket_path)?;
        let mut seen=std::collections::BTreeSet::new();
        if self.targets.is_empty()||self.targets.len()>128{return Err(Invalid("invalid gate target count"));}
        for id in &self.targets{if !target(id)||!seen.insert(id){return Err(Invalid("invalid or duplicate gate target"));}}Ok(())
    }
}
pub const CONTROL_BYTES:usize=64*1024;
#[derive(Debug,Serialize,Deserialize,JsonSchema)]
pub enum ControlProtocol {#[serde(rename="mrc-gate-control")] Gate}
#[derive(Debug,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ControlRequest {pub protocol:ControlProtocol,#[schemars(extend("const"=2))]pub version:u8,#[schemars(with="crate::TraceId")]pub id:String,pub command:ControlCommand}
#[derive(Debug,Serialize,Deserialize,JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum ControlCommand {
    /// Read-only responsiveness check; never provisions an export.
    Ping {},
    Ensure {connection:Option<super::ssh::Connection>,targets:Vec<String>},
    Release {export_id:String},
}
impl Validate for ControlRequest {
    fn validate(&self)->Result<(),Invalid>{
        if self.version!=2||crate::report::uuid(&self.id).is_err(){return Err(Invalid("invalid gate control request"));}
        match &self.command {
            ControlCommand::Ping{}=>{},
            ControlCommand::Ensure{connection,targets}=>{
                if let Some(c)=connection{c.validate()?;}
                Access{control_socket_path:"/unused".into(),targets:targets.clone()}.validate()?;
            },
            ControlCommand::Release{export_id}=>{if !target(export_id){return Err(Invalid("invalid export identity"));}},
        }Ok(())
    }
}
#[derive(Debug,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ControlReply {#[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]pub report_id:Option<String>,pub protocol:ControlProtocol,#[schemars(extend("const"=2))]pub version:u8,#[schemars(with="crate::TraceId")]pub id:String,pub result:ControlResult}
#[derive(Debug,Serialize,Deserialize,JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum ControlResult {
    Pong {},
    Ready {export_id:Option<String>,socket_path:PathBuf},
    Released {},
    Error {code:String,effects_uncertain:bool},
}
impl Validate for ControlReply {
    fn validate(&self)->Result<(),Invalid>{
        if self.version!=2||crate::report::uuid(&self.id).is_err(){return Err(Invalid("invalid control reply"));}
        if let Some(id)=&self.report_id{crate::report::uuid(id)?;}
        if matches!(self.result,ControlResult::Error{..})!=self.report_id.is_some(){return Err(Invalid("control error reference mismatch"));}
        if let ControlResult::Ready{export_id,socket_path}=&self.result {
            socket(socket_path)?;if export_id.as_ref().is_some_and(|id|!target(id)){return Err(Invalid("invalid export identity"));}
        }Ok(())
    }
}

#[cfg(test)]
mod connectivity_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn access_rejects_empty_duplicate_and_invalid_targets() {
        for targets in [vec![],vec!["goal","goal"],vec!["not/a/target"]] {
            let access:Access=serde_json::from_value(json!({"control_socket_path":"/private/control","targets":targets})).unwrap();
            assert!(access.validate().is_err());
        }
    }
    #[test]
    fn provisioning_control_is_not_a_callback_request() {
        let request=json!({"protocol":"mrc-gate-control","version":2,"id":"12345678-1234-4234-8234-123456789abc","command":{"type":"ensure","connection":null,"targets":["goal"]}});
        assert!(crate::codec::decode::<ControlRequest>(request.to_string().as_bytes(),CONTROL_BYTES).is_ok());
        assert!(crate::codec::decode::<Request>(request.to_string().as_bytes(),REQUEST_BYTES).is_err());
        let mut invalid=request;invalid["command"]["remote_socket"]=json!("/must-not-be-client-allocated");
        assert!(crate::codec::decode::<ControlRequest>(invalid.to_string().as_bytes(),CONTROL_BYTES).is_err());
    }
    #[test]
    fn control_and_callback_listeners_must_differ() {
        let config:Config=serde_json::from_value(json!({"socket_path":"/gate","control_socket_path":"/gate","targets":{},"max_connections":1,"max_timeout_seconds":1})).unwrap();
        assert!(config.validate().is_err());
    }
}
