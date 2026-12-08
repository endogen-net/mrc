//! Private error storage API. Not an Output socket protocol.
use serde::{Serialize,Deserialize};
use serde_json::Value;
use crate::validation::{Validate,Invalid};
mod query;
pub use query::*;
pub const REQUEST_BYTES:usize=128*1024;
pub const REPLY_BYTES:usize=2*1024*1024;
pub const READ_BYTES:usize=1024*1024;
pub const APPEND_BYTES:usize=32768;
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
pub enum Protocol {#[serde(rename="mrc-error-store")] Store}
#[derive(Debug,Clone,Serialize,schemars::JsonSchema)]
#[schemars(extend("unevaluatedProperties"=false))]
pub struct Request {
 pub protocol:Protocol,#[schemars(extend("const" = 1))] pub version:u8,#[schemars(with="crate::TraceId")] pub request_id:String,
 #[serde(flatten)] pub operation:Operation,
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="operation",content="input",rename_all="snake_case",deny_unknown_fields)]
pub enum Operation {Ping(Ping),Append(Append),Settle(Settle),List(List),Get(Get),GetObservation(GetObservation),ReadRaw(ReadRaw),ReadEvidence(ReadEvidence)}
impl Operation {
 pub fn name(&self)->&'static str {match self{Self::Ping(_)=>"ping",Self::Append(_)=>"append",Self::Settle(_)=>"settle",Self::List(_)=>"list",Self::Get(_)=>"get",Self::GetObservation(_)=>"get_observation",Self::ReadRaw(_)=>"read_raw",Self::ReadEvidence(_)=>"read_evidence"}}
}
impl Request {
 pub fn new(request_id:String,operation:&str,input:Value)->Result<Self,serde_json::Error>{
  Ok(Self{protocol:Protocol::Store,version:1,request_id,operation:serde_json::from_value(serde_json::json!({"operation":operation,"input":input}))?})
 }
}
impl<'de> Deserialize<'de> for Request {
 fn deserialize<D:serde::Deserializer<'de>>(deserializer:D)->Result<Self,D::Error>{
  #[derive(Deserialize)]#[serde(deny_unknown_fields)]
  struct Envelope {protocol:Protocol,version:u8,request_id:String,operation:String,input:Value}
  let e=Envelope::deserialize(deserializer)?;
  let mut request=Self::new(e.request_id,&e.operation,e.input).map_err(serde::de::Error::custom)?;
  request.protocol=e.protocol;request.version=e.version;Ok(request)
 }
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="status",rename_all="snake_case",deny_unknown_fields)]
pub enum Reply {
 Ok{protocol:Protocol,#[schemars(extend("const"=1))]version:u8,#[schemars(with="crate::TraceId")]request_id:String,#[schemars(extend("type"="object"))]result:Value},
 Error{protocol:Protocol,#[schemars(extend("const"=1))]version:u8,#[schemars(with="crate::TraceId")]request_id:String,error:Refusal},
}
/// Non-mutating liveness exchange; no synthetic evidence or storage probe.
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ping {}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pong {pub ready:bool}
impl Validate for Pong {
 fn validate(&self)->Result<(),Invalid>{if self.ready{Ok(())}else{Err(Invalid("Error service is not ready"))}}
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Refusal {#[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]pub code:String,#[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(with="Option<crate::TraceId>",transform=crate::schemas::non_nullable)]pub report_id:Option<String>}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Emitter {#[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]pub component:String,#[schemars(with="crate::TraceId")]pub instance_id:String}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Expected {
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(length(min=1),extend("x-mrc-max-bytes"=256),transform=crate::schemas::non_nullable)]pub component:Option<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub trace_id:Option<crate::TraceId>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(length(min=1),extend("x-mrc-max-bytes"=256),transform=crate::schemas::non_nullable)]pub request_id:Option<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(length(min=1),extend("x-mrc-max-bytes"=256),transform=crate::schemas::non_nullable)]pub operation:Option<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub executable:Option<String>,
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum BoundaryKind {MrcProcess,ServiceStderr,SshTransport,RootSupervision}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {pub observer:Emitter,pub boundary_kind:BoundaryKind,pub expected:Expected,#[serde(default,skip_serializing_if="Vec::is_empty")]pub source_exclusions:Vec<String>}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Append {#[schemars(with="crate::TraceId")]pub observation_id:String,pub offset:u64,#[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub descriptor:Option<Descriptor>,#[schemars(length(min=4,max=43692),extend("contentEncoding"="base64","x-mrc-decoded-max-bytes"=APPEND_BYTES))]pub data_base64:String}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settle {#[schemars(with="crate::TraceId")]pub observation_id:String,#[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub descriptor:Option<Descriptor>,pub observed_bytes:u64,pub eof:bool,#[schemars(extend("type"="object"))]pub process:Value,#[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub retention_gap:Option<Value>}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
 #[serde(default)]pub after:u64,#[serde(default="page_limit")]#[schemars(range(min=1,max=100))]pub limit:usize,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub trace_id:Option<crate::TraceId>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(with="Option<crate::TraceId>",transform=crate::schemas::non_nullable)]pub report_id:Option<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(with="Option<crate::TraceId>",transform=crate::schemas::non_nullable)]pub observation_id:Option<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(with="Option<crate::TraceId>",transform=crate::schemas::non_nullable)]pub instance_id:Option<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(length(min=1),extend("x-mrc-max-bytes"=256),transform=crate::schemas::non_nullable)]pub request_id:Option<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub level:Option<crate::report::Level>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(length(min=1),extend("x-mrc-max-bytes"=256),transform=crate::schemas::non_nullable)]pub code:Option<String>,
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]#[schemars(transform=crate::schemas::non_nullable)]pub since_ms:Option<i64>,
}
fn page_limit()->usize{100}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Get {#[schemars(with="crate::TraceId")]pub report_id:String}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetObservation {#[schemars(with="crate::TraceId")]pub observation_id:String,#[serde(default)]pub after:u64}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadRaw {#[schemars(with="crate::TraceId")]pub observation_id:String,pub offset:u64,#[schemars(range(min=1,max=READ_BYTES))]pub length:usize}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadEvidence {#[schemars(with="crate::TraceId")]pub report_id:String,#[schemars(length(min=1),extend("x-mrc-max-bytes"=128))]pub attachment:String,pub offset:u64,#[schemars(range(min=1,max=READ_BYTES))]pub length:usize}
impl Validate for Descriptor {
 fn validate(&self)->Result<(),Invalid>{
  crate::report::uuid(&self.observer.instance_id)?;
  if self.observer.component.is_empty()||self.observer.component.len()>256{return Err(Invalid("invalid observer component"));}
  for value in [&self.expected.component,&self.expected.request_id,&self.expected.operation] {
   if value.as_ref().is_some_and(|v|v.is_empty()||v.len()>256||v.contains('\0')){return Err(Invalid("invalid expected identity"));}
  }
  if self.expected.executable.as_ref().is_some_and(|v|v.is_empty()||v.contains('\0')){return Err(Invalid("invalid executable binding"));}
  Ok(())
 }
}
impl Validate for Request {
 fn validate(&self)->Result<(),Invalid>{
  if self.version!=1{return Err(Invalid("unsupported storage version"));}crate::report::uuid(&self.request_id)?;
  match &self.operation{
   Operation::Ping(_)=>{},
   Operation::Append(a)=>{use base64::Engine;crate::report::uuid(&a.observation_id)?;
    let b=base64::engine::general_purpose::STANDARD.decode(&a.data_base64).map_err(|_|Invalid("invalid append base64"))?;
    if b.is_empty()||b.len()>APPEND_BYTES||a.offset.checked_add(b.len() as u64).is_none(){return Err(Invalid("invalid append range"));}
    if let Some(d)=&a.descriptor{d.validate()?;}
   },
   Operation::Settle(s)=>s.validate()?,
   Operation::List(l)=>{if !(1..=100).contains(&l.limit){return Err(Invalid("invalid page bound"));}for id in [&l.report_id,&l.observation_id,&l.instance_id]{if let Some(id)=id{crate::report::uuid(id)?;}}for value in [&l.request_id,&l.code]{if value.as_ref().is_some_and(|v|v.is_empty()||v.len()>256||v.contains('\0')){return Err(Invalid("invalid lookup identity"));}}},
   Operation::Get(g)=>crate::report::uuid(&g.report_id)?,
   Operation::GetObservation(g)=>crate::report::uuid(&g.observation_id)?,
   Operation::ReadRaw(r)=>{crate::report::uuid(&r.observation_id)?;read_range(r.offset,r.length)?;},
   Operation::ReadEvidence(r)=>{crate::report::uuid(&r.report_id)?;read_range(r.offset,r.length)?;if r.attachment.is_empty()||r.attachment.len()>128{return Err(Invalid("invalid attachment name"));}},
  }Ok(())
 }
}
fn read_range(offset:u64,length:usize)->Result<(),Invalid>{if length==0||length>READ_BYTES||offset.checked_add(length as u64).is_none(){Err(Invalid("invalid read range"))}else{Ok(())}}
impl Validate for Reply {
 fn validate(&self)->Result<(),Invalid>{
  let(version,id)=match self{Self::Ok{version,request_id,result,..}=>{if !result.is_object(){return Err(Invalid("storage result must be an object"));}(version,request_id)},Self::Error{version,request_id,error,..}=>{
   if error.code.is_empty()||error.code.len()>256||error.code.contains('\0'){return Err(Invalid("invalid refusal code"));}
   if let Some(id)=&error.report_id{crate::report::uuid(id)?;}(version,request_id)
  }};
  if *version!=1{return Err(Invalid("unsupported storage reply"));}crate::report::uuid(id)
 }
}


/// Explicit query binding. Producers and the storage service do not inspect it.
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryConfig {
 #[schemars(extend("x-mrc-sensitive"=false,"x-mrc-path-kind"="unix-socket"))]
 pub socket_path:std::path::PathBuf,
}
impl Validate for QueryConfig {fn validate(&self)->Result<(),Invalid>{crate::interfaces::runtime_gate::socket(&self.socket_path)}}
pub fn is_query(operation:&str)->bool {matches!(operation,"list"|"get"|"get_observation"|"read_raw"|"read_evidence")}
/// Derive the component query inputs from the same storage operation types.
pub fn query_request_schema()->Value {
 let operations=crate::schemas::generated::<Operation>();let mut variants=Vec::new();
 for operation in operations["oneOf"].as_array().expect("tagged storage operations") {
  let name=operation["properties"]["operation"]["const"].as_str().expect("operation tag");
  if !is_query(name){continue;}
  let mut request=crate::schemas::generated::<crate::component::Request<Value,QueryConfig>>();
  request["properties"]["operation"]=operation["properties"]["operation"].clone();
  request["properties"]["input"]=operation["properties"]["input"].clone();variants.push(request);
 }
 serde_json::json!({"$schema":"https://json-schema.org/draft/2020-12/schema","oneOf":variants})
}

impl Validate for Settle {
 fn validate(&self)->Result<(),Invalid>{
  crate::report::uuid(&self.observation_id)?;
  if !self.process.is_object()||self.retention_gap.as_ref().is_some_and(|g|!g.is_object()){return Err(Invalid("process and retention facts must be objects"));}
  if let Some(d)=&self.descriptor{d.validate()?;}Ok(())
 }
}
