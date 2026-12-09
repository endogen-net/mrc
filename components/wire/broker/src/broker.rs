//! Optional receiver-owned socket service; no action or model semantics.
/// Read-only snapshot. Advertisement is desired intent, not proof of Host presence.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EndpointInfo {
    pub target_id: String,
    /// Producer ingress, NOT a consumer-readable stream.
    pub socket_path: String,
    pub deleting: bool,
    /// Owned listener task and socket identity were intact at inspection.
    pub ingress_ready: bool,
    /// Broker currently has a fanout channel accepting Attach for this ID.
    pub attach_available: bool,
    pub advertisement: Option<AdvertisementInfo>,
    pub collection: Option<CollectionInfo>,
    pub exports: Vec<ExportInfo>,
}
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdvertisementInfo {
    pub host_socket: String,
    pub select: crate::output::Selection,
    /// Applicability, not exclusive ownership or admitted activity targets.
    pub scope: super::host::Scope,
}
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportInfo {
    pub export_id: String,
    pub remote_socket: String,
    /// Local SSH process observation only, not remote reachability.
    pub forward_process_alive: bool,
}
impl crate::validation::Validate for EndpointInfo {
    fn validate(&self) -> Result<(), crate::validation::Invalid> {
        use crate::validation::Invalid;
        crate::output::identifier(&self.target_id)?;
        super::runtime_gate::socket(std::path::Path::new(&self.socket_path))?;
        if self.deleting && self.attach_available {
            return Err(Invalid("deleting endpoint accepts no attachments"));
        }
        if let Some(c)=&self.collection{c.validate()?;}
        if let Some(a) = &self.advertisement {
            super::runtime_gate::socket(std::path::Path::new(&a.host_socket))?;
            super::host::Registration {
                target: crate::output::Target {
                    producer_sockets:Default::default(), id: self.target_id.clone(),
                    socket_path: self.socket_path.clone(),
                    select: a.select.clone(),
                },
                scope: a.scope.clone(),
            }
            .validate()?;
        }
        if self.exports.len() > 128 {
            return Err(Invalid("broker export bound"));
        }
        let mut ids = std::collections::BTreeSet::new();
        for e in &self.exports {
            crate::output::identifier(&e.export_id)?;
            super::runtime_gate::socket(std::path::Path::new(&e.remote_socket))?;
            if !ids.insert(&e.export_id) {
                return Err(Invalid("duplicate export"));
            }
        }
        Ok(())
    }
}
use serde::{Serialize,Deserialize};
use crate::validation::{Validate,Invalid};
pub const VERSION:u8=9;
pub const MAX_CONTROL:usize=65536;
/// One registered declaration plus bounded export facts.
pub const MAX_RESPONSE:usize=131072;
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="kebab-case")]
pub enum Protocol {MrcBroker}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {pub request_id:crate::TraceId,pub protocol:Protocol,#[schemars(extend("const" = 9))] pub version:u8,pub command:Command}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="operation",rename_all="snake_case",deny_unknown_fields)]
pub enum Command {
ConfigureCollection{target_id:String,enabled:bool,#[serde(default="default_collection_bytes")]max_bytes:u64},
ReadCollection{target_id:String,collection_id:crate::TraceId,offset:u64,max_bytes:u32,wait_ms:u32},Route{target_id:String,socket_path:String,connection:super::ssh::Connection},Register{target_id:String,host_socket:String,select:crate::output::Selection,scope:super::host::Scope},Delete{target_id:String,#[serde(default,skip_serializing_if="Option::is_none")]expected_collection:Option<crate::TraceId>},Open{target_id:String},Expose{target_id:String,export_id:String,export:super::ssh::Export},Attach{target_id:String},Inspect{target_id:String},List{}}
impl Validate for Request {fn validate(&self)->Result<(),Invalid>{if self.version!=VERSION{return Err(Invalid("unsupported broker version"));}match &self.command{
Command::ConfigureCollection{target_id,max_bytes,..}=>{crate::output::identifier(target_id)?;if *max_bytes==0||*max_bytes>MAX_COLLECTION_BYTES{return Err(Invalid("invalid collection bound"));}},
Command::ReadCollection{target_id,max_bytes,wait_ms,..}=>{crate::output::identifier(target_id)?;if *max_bytes==0||*max_bytes>65536||*wait_ms>30000{return Err(Invalid("invalid collection read bounds"));}},Command::Route{target_id,socket_path,connection}=>{crate::output::identifier(target_id)?;super::runtime_gate::socket(std::path::Path::new(socket_path))?;connection.validate()?;},Command::Register{target_id,host_socket,select,scope}=>{super::runtime_gate::socket(std::path::Path::new(host_socket))?;super::host::Registration{target:crate::output::Target{producer_sockets:Default::default(), id:target_id.clone(),socket_path:"/validation.sock".into(),select:select.clone()},scope:scope.clone()}.validate()?;},Command::Inspect{target_id}|Command::Open{target_id}|Command::Attach{target_id}|Command::Delete{target_id,..}=>crate::output::identifier(target_id)?,Command::Expose{target_id,export_id,export}=>{crate::output::identifier(target_id)?;crate::output::identifier(export_id)?;export.validate()?;},Command::List{}=>{}}Ok(())}}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Response {pub request_id:crate::TraceId,#[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]pub report_id:Option<String>,pub protocol:Protocol,#[schemars(extend("const" = 9))] pub version:u8,pub reply:Reply}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Reply {
CollectionConfigured{target_id:String,collection:Option<CollectionInfo>},
CollectionRead{target_id:String,collection:CollectionInfo,offset:u64,next_offset:u64,data_base64:String},Registered{target_id:String,socket_path:String,reference:super::host::RegistrationRef},Deleted{target_id:String},Exposed{target_id:String,export_id:String,socket_path:String},Opened{target_id:String,socket_path:String},Attached{target_id:String},Targets{target_ids:Vec<String>},Endpoint{endpoint:EndpointInfo},Error{code:String,effects_uncertain:bool}}
impl Validate for Response {fn validate(&self)->Result<(),Invalid>{
 if self.version!=VERSION{return Err(Invalid("unsupported broker response"));}
 if let Some(id)=&self.report_id{crate::report::uuid(id)?;}
 if matches!(&self.reply,Reply::Error{..})!=self.report_id.is_some(){return Err(Invalid("service error reference mismatch"));}
 match &self.reply {
  Reply::CollectionConfigured{target_id,collection}=>{crate::output::identifier(target_id)?;if let Some(c)=collection{c.validate()?;}},
  Reply::CollectionRead{target_id,collection,offset,next_offset,data_base64}=>validate_collection_read(target_id,collection,*offset,*next_offset,data_base64)?,
  Reply::Registered{target_id,socket_path,reference}=>{crate::output::identifier(target_id)?;reference.validate()?;if socket_path!=&reference.socket_path{return Err(Invalid("registration socket mismatch"));}},
  Reply::Opened{target_id,socket_path}=>{
   crate::output::identifier(target_id)?;
   if !socket_path.starts_with('/')||socket_path.contains('\0')||std::os::unix::net::SocketAddr::from_pathname(socket_path).is_err(){return Err(Invalid("invalid broker endpoint"));}
  },
  Reply::Exposed{target_id,export_id,socket_path}=>{crate::output::identifier(target_id)?;crate::output::identifier(export_id)?;super::runtime_gate::socket(std::path::Path::new(socket_path))?;},
  Reply::Deleted{target_id}|Reply::Attached{target_id}=>crate::output::identifier(target_id)?,
  Reply::Endpoint{endpoint}=>endpoint.validate()?,
  Reply::Targets{target_ids}=>{for id in target_ids{crate::output::identifier(id)?;}},
  Reply::Error{code,..}=>if !matches!(code.as_str(),"collection_disabled"|"collection_changed"|"collection_conflict"|"collection_unavailable"|"invalid_cursor"|"registration_unavailable"|"not_found"|"endpoint_unavailable"|"export_conflict"|"export_unavailable"){return Err(Invalid("unknown broker error"));}
 }Ok(())
}}

/// Shared validation for service and model-tool collection chunks. Chunks are
/// arbitrary byte ranges, not necessarily complete UTF-8 or Output records.
pub fn validate_collection_read(
    target_id: &str,
    collection: &CollectionInfo,
    offset: u64,
    next_offset: u64,
    data_base64: &str,
) -> Result<(), Invalid> {
    use base64::Engine;
    crate::output::identifier(target_id)?;
    collection.validate()?;
    if data_base64.len() > 87384 {
        return Err(Invalid("collection data bound"));
    }
    let data = base64::engine::general_purpose::STANDARD.decode(data_base64)
        .map_err(|_| Invalid("invalid collection data"))?;
    if data.len() > 65536
        || offset.checked_add(data.len() as u64) != Some(next_offset)
        || next_offset > collection.retained_bytes
    {
        return Err(Invalid("collection cursor mismatch"));
    }
    Ok(())
}

/// Collections retain a bounded prefix for this Broker process only.
pub const MAX_COLLECTION_BYTES:u64=256*1024*1024;
pub fn default_collection_bytes()->u64{64*1024*1024}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionInfo {
 pub collection_id:crate::TraceId,
 pub max_bytes:u64,
 pub retained_bytes:u64,
 pub observed_records:u64,
 pub dropped_records:u64,
 pub stopped:Option<CollectionStop>,
}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum CollectionStop{Limit,WriteFailed}
impl Validate for CollectionInfo {fn validate(&self)->Result<(),Invalid>{
 if self.max_bytes==0||self.max_bytes>MAX_COLLECTION_BYTES||self.retained_bytes>self.max_bytes||self.dropped_records>self.observed_records||self.dropped_records>0&&self.stopped.is_none(){return Err(Invalid("invalid collection state"));}Ok(())
}}
