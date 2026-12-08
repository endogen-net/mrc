//! Shared executable selection; no launch, lookup or runtime policy.
use serde::{Serialize,Deserialize};
use std::path::PathBuf;
use crate::validation::Invalid;
/// Retention for a hosted process. Prepared selection is returned by the
/// preparation owner, not resolved from its mutable configuration by Host.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Retention {#[default] Environment,Prepared}
pub const RETENTION_HANDOFF_LIMIT:usize=4096;
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="kebab-case")]
pub enum RetentionProtocol {MrcRetention}
/// One stdout record before process replacement. A null socket explicitly
/// disables retention; paths are interpreted on the immediate caller's host.
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RetentionHandoff {
 pub protocol:RetentionProtocol,#[schemars(extend("const"=2))]pub version:u8,pub trace_id:crate::TraceId,
 #[serde(deserialize_with="required_socket")]
 #[schemars(required)]
 pub socket:Option<PathBuf>,
 /// Possible exec replacement, not evidence that it has started. Preparation
 /// may still fail. Both owners retain the same outer trace/request identity.
 #[serde(deserialize_with="required_replacement")]
 #[schemars(required)]
 pub replacement:Option<Replacement>,
}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Replacement{#[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]pub component:String,pub ssh:bool}
fn required_replacement<'de,D:serde::Deserializer<'de>>(d:D)->Result<Option<Replacement>,D::Error>{Option::deserialize(d)}
fn required_socket<'de,D:serde::Deserializer<'de>>(d:D)->Result<Option<PathBuf>,D::Error>{Option::deserialize(d)}
impl crate::validation::Validate for RetentionHandoff {
 fn validate(&self)->Result<(),Invalid>{
  if self.version!=2{return Err(Invalid("unsupported retention handoff"));}
  if let Some(path)=&self.socket{super::runtime_gate::socket(path)?;}
  if let Some(replacement)=&self.replacement{crate::report::bounded(&replacement.component,256)?;}Ok(())
 }
}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionReady {pub protocol:RetentionProtocol,pub version:u8,pub trace_id:crate::TraceId}
impl crate::validation::Validate for RetentionReady {
 fn validate(&self)->Result<(),Invalid>{if self.version==2{Ok(())}else{Err(Invalid("unsupported retention acknowledgement"))}}
}
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Address {
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub ssh: Option<super::ssh::Connection>,
    pub command: PathBuf,
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub discovery: Option<Discovery>,
}
/// Endpoint addresses share one selected component's resource configuration.
/// `client` is interpreted by independent callers, not by the execution host.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub ssh: Option<super::ssh::Connection>,
    pub command: PathBuf,
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub discovery: Option<Discovery>,
    #[serde(default, deserialize_with="crate::deserialize_present", skip_serializing_if="Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub client: Option<Address>,
}
impl Endpoint {
    pub fn new(execution: Address) -> Self {
        Self { ssh: execution.ssh, command: execution.command, args: execution.args,
            discovery: execution.discovery, client: None }
    }
    /// Select once. Failure is not permission to retry through the other route.
    pub fn client_endpoint(&self) -> Self {
        self.client.as_ref().map_or_else(|| self.clone(), |client| Self::new(client.clone()))
    }
    pub fn discovery_args(&self) -> Vec<String> {
        self.discovery.as_ref().map(|d|d.args.clone())
            .unwrap_or_else(||vec!["describe".into(),"--json".into()])
    }
}
/// Explicit launcher discovery arguments and the target-advertised invocation.
/// For SSH the JSON stays on stdin; these arguments contain only the fixed command.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Discovery {
    /// Fixed launcher arguments used for static target discovery.
    #[schemars(extend("x-mrc-sensitive"=true))]
    pub args:Vec<String>,
    /// Invocation words that the target must advertise for execution.
    #[schemars(extend("x-mrc-sensitive"=false))]
    pub invocation:Vec<String>
}
pub fn absolute(s:&str)->Result<(),Invalid>{if !s.starts_with('/')||s.contains('\0'){Err(Invalid("absolute NUL-free path required"))}else{Ok(())}}
fn validate_address(ssh:Option<&super::ssh::Connection>,command:&std::path::Path,args:&[String],discovery:Option<&Discovery>)->Result<(),Invalid>{
    if let Some(ssh)=ssh{crate::validation::Validate::validate(ssh)?;}
    absolute(command.to_str().ok_or(Invalid("UTF-8 command required"))?)?;
    if args.iter().chain(discovery.iter().flat_map(|d|d.args.iter().chain(&d.invocation))).any(|a|a.contains('\0')){return Err(Invalid("invalid endpoint argument"));}
    Ok(())
}
pub fn address(e:&Address)->Result<(),Invalid>{validate_address(e.ssh.as_ref(),&e.command,&e.args,e.discovery.as_ref())}
pub fn endpoint(e:&Endpoint)->Result<(),Invalid>{
    validate_address(e.ssh.as_ref(),&e.command,&e.args,e.discovery.as_ref())?;
    if let Some(client)=&e.client{address(client)?;}Ok(())
}

impl crate::validation::Validate for Address {
    fn validate(&self)->Result<(),Invalid> {address(self)}
}

impl crate::validation::Validate for Endpoint {
    fn validate(&self)->Result<(),Invalid> {endpoint(self)}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prepared_retention_requires_explicit_disable_and_validates_its_version(){
        let value=serde_json::json!({"protocol":"mrc-retention","version":2,"trace_id":"550e8400-e29b-41d4-a716-446655440000","socket":null,"replacement":null});
        let decode=|value:&serde_json::Value|crate::codec::decode::<RetentionHandoff>(&serde_json::to_vec(value).unwrap(),RETENTION_HANDOFF_LIMIT);
        assert!(decode(&value).is_ok());
        let mut missing=value.clone();missing.as_object_mut().unwrap().remove("socket");assert!(decode(&missing).is_err());
        let mut bad=value.clone();bad["version"]=serde_json::json!(1);assert!(decode(&bad).is_err());
        let mut missing=value.clone();missing.as_object_mut().unwrap().remove("replacement");assert!(decode(&missing).is_err());
        let mut replacement=value.clone();replacement["replacement"]=serde_json::json!({"component":"mrc-run","ssh":true});assert!(decode(&replacement).is_ok());
        replacement["replacement"]["component"]=serde_json::json!("");assert!(decode(&replacement).is_err());
        let mut bad=value.clone();bad["socket"]=serde_json::json!("relative.sock");assert!(decode(&bad).is_err());
        let mut bad=value;bad["unexpected"]=serde_json::json!(true);assert!(decode(&bad).is_err());
    }
    #[test]
    fn structured_ssh_endpoint_roundtrips_and_validates() {
        let e:Endpoint=crate::codec::decode(br#"{"command":"/opt/mrc/bin/mrc-execute","args":["invoke"],"ssh":{"ssh_binary":"/usr/bin/ssh","destination":"server1","config_file":"/home/me/.ssh/config"}}"#,4096).unwrap();
        endpoint(&e).unwrap();
        assert_eq!(e.ssh.as_ref().unwrap().destination,"server1");
        let mut bad=e.clone();bad.ssh.as_mut().unwrap().destination="-bad".into();
        assert!(endpoint(&bad).is_err());
        let local:Endpoint=crate::codec::decode(br#"{"command":"/opt/mrc/bin/mrc-execute","args":["invoke"]}"#,4096).unwrap();
        assert!(local.ssh.is_none());
        assert!(serde_json::to_value(local).unwrap().get("ssh").is_none());
    }
}
