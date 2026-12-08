//! Authoritative mrc-message/2 reporting and streaming evidence contract.
//! Pure types and validation; identity allocation and I/O belong to Reporting.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use crate::validation::{Invalid, Validate};
use base64::{Engine, engine::general_purpose::STANDARD};
/// Terminal owner receipt for cessation of owned work after cancellation.
pub const CANCEL_WORK_STOPPED: &str = "cancel_work_stopped";
/// Reserved shared-observer report code. Carries the original stream as evidence.
pub const UPSTREAM_EVIDENCE: &str = "observed_dependency_evidence";
pub const RETENTION_FAILURE: &str = "error_path_failed";
pub const VERSION: u8 = 2;
pub const FRAME_BYTES: usize = 65_536;
pub const CHUNK_BYTES: usize = 32_768;
pub const MESSAGE_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Level { Error, Warning }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Disposition { Observation, Terminal }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum Representation { ObservedBytes, SerializedFacts }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum EndedBy { Eof, ReadFailure, SourceLimit, Cancelled, Unavailable }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationRef {
    #[schemars(with="crate::TraceId")]
    pub observation_id: String,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub component: Option<String>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    #[schemars(regex(pattern="^[A-Za-z0-9_.-]+$"),length(min=1,max=128))]
    pub name: String,
    pub source: String,
    pub media_type: String,
    pub representation: Representation,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub transformations: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("allOf" = serde_json::json!([
 {"if":{"properties":{"disposition":{"const":"terminal"}}},"then":{"required":["outcome"],"properties":{"level":{"const":"error"}}},"else":{"not":{"anyOf":[{"required":["outcome"]},{"required":["settlement"]}]}}},
 {"if":{"required":["settlement"]},"then":{"properties":{"outcome":{"enum":["failed","delivery_failed"]}}}}
])))]
pub struct Report {
    pub protocol: ReportProtocol,
    #[schemars(extend("const" = VERSION))]
    pub version: u8,
    pub record: ReportRecord,
    #[schemars(with="crate::TraceId")]
    pub report_id: String,
    #[schemars(with="crate::TraceId")]
    pub instance_id: String,
    #[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]
    pub component: String,
    #[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]
    pub component_version: String,
    #[schemars(schema_with="crate::correlation::timestamp_schema")]
    pub timestamp_ms: i64,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub trace_id: Option<crate::TraceId>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]
    pub request_id: Option<String>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]
    pub operation: Option<String>,
    pub level: Level,
    pub disposition: Disposition,
    #[schemars(regex(pattern = "^[a-z][a-z0-9_]*$"), length(min = 1, max = 256))]
    pub code: String,
    #[schemars(length(min = 1), extend("x-mrc-max-bytes" = MESSAGE_BYTES))]
    pub message: String,
    #[schemars(range(min = 1))]
    pub facts_version: u32,
    pub facts: Map<String,Value>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(with="Option<Vec<crate::TraceId>>",extend("uniqueItems"=true))]
    pub causes: Option<Vec<String>>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(with="Option<Vec<crate::TraceId>>",extend("uniqueItems"=true))]
    pub related: Option<Vec<String>>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub dependencies: Option<Vec<ObservationRef>>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub outcome: Option<crate::message::ErrorOutcome>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub settlement: Option<crate::message::Settlement>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub attachments: Option<Vec<Attachment>>,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    #[schemars(length(min=1),extend("x-mrc-max-bytes"=256))]
    pub build_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum ReportProtocol { #[serde(rename="mrc-message")] Message }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum ReportRecord { #[serde(rename="report")] Report }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum EvidenceRecord { #[serde(rename="evidence")] Evidence }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum EndRecord { #[serde(rename="evidence_end")] End }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub protocol: ReportProtocol,
    #[schemars(extend("const" = VERSION))]
    pub version: u8,
    pub record: EvidenceRecord,
    #[schemars(with="crate::TraceId")]
    pub report_id: String,
    #[schemars(regex(pattern="^[A-Za-z0-9_.-]+$"),length(min=1,max=128))]
    pub name: String,
    pub offset: u64,
    #[schemars(length(min=4,max=43692),extend("contentEncoding"="base64"))]
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvidenceEnd {
    pub protocol: ReportProtocol,
    #[schemars(extend("const" = VERSION))]
    pub version: u8,
    pub record: EndRecord,
    #[schemars(with="crate::TraceId")]
    pub report_id: String,
    #[schemars(regex(pattern="^[A-Za-z0-9_.-]+$"),length(min=1,max=128))]
    pub name: String,
    pub bytes_emitted: u64,
    #[schemars(regex(pattern="^[0-9a-f]{64}$"))]
    pub sha256: String,
    pub source_complete: bool,
    pub ended_by: EndedBy,
    #[serde(default, deserialize_with = "crate::deserialize_present", skip_serializing_if = "Option::is_none")]
    #[schemars(transform = crate::schemas::non_nullable)]
    pub source_bytes_observed: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Frame { Report(Report), Evidence(Evidence), End(EvidenceEnd) }

pub fn uuid(value: &str) -> Result<(), Invalid> {
    if value.len()!=36 || uuid::Uuid::parse_str(value).is_err() { return Err(Invalid("expected UUID")); }
    Ok(())
}
pub(crate) fn bounded(value:&str, max:usize)->Result<(),Invalid>{
    if value.is_empty() || value.len()>max {Err(Invalid("empty or oversized field"))} else {Ok(())}
}
fn name(value:&str)->Result<(),Invalid>{
    bounded(value,128)?;
    if !value.bytes().all(|b|b.is_ascii_alphanumeric() || b"_-.".contains(&b)){return Err(Invalid("invalid attachment name"));}
    Ok(())
}
pub(crate) fn owner_code(code:&str)->Result<(),Invalid>{
 bounded(code,256)?;
 if !code.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit()||b==b'_')||!code.as_bytes()[0].is_ascii_lowercase(){return Err(Invalid("invalid owner code"));}Ok(())
}
impl Validate for ObservationRef {
    fn validate(&self)->Result<(),Invalid>{uuid(&self.observation_id)?;
        if let Some(s)=&self.component {bounded(s,256)?;}
        if let Some(s)=&self.request_id {bounded(s,256)?;}
        Ok(())
    }
}
impl Validate for Report {
    fn validate(&self)->Result<(),Invalid>{
        if self.version!=VERSION {return Err(Invalid("unsupported reporting version"));}
        uuid(&self.report_id)?;uuid(&self.instance_id)?;
        bounded(&self.component,256)?;bounded(&self.component_version,256)?;
        bounded(&self.code,256)?;bounded(&self.message,MESSAGE_BYTES)?;
        owner_code(&self.code)?;
        if self.facts_version==0 {return Err(Invalid("invalid facts version"));}
        if let Some(s)=&self.request_id {bounded(s,256)?;}
        if let Some(s)=&self.operation {bounded(s,256)?;}
        if let Some(s)=&self.build_id {bounded(s,256)?;}
        match (self.level,self.disposition,self.outcome) {
            (Level::Error,Disposition::Terminal,Some(_))=>{},
            (_,Disposition::Observation,None) if self.settlement.is_none()=>{},
            _=>return Err(Invalid("invalid reporting disposition/outcome")),
        }
        if self.settlement.is_some() && !matches!(self.outcome,Some(crate::message::ErrorOutcome::Failed|crate::message::ErrorOutcome::DeliveryFailed)){return Err(Invalid("invalid uncertain terminal outcome"));}
        for links in [&self.causes,&self.related].into_iter().flatten(){
            let mut seen=std::collections::HashSet::new();
            for id in links {uuid(id)?;if id==&self.report_id||!seen.insert(id){return Err(Invalid("duplicate or self report link"));}}
        }
        if let Some(refs)=&self.dependencies {let mut seen=std::collections::HashSet::new();for r in refs{r.validate()?;if !seen.insert(&r.observation_id){return Err(Invalid("duplicate dependency"));}}}
        if let Some(attachments)=&self.attachments {
            let mut seen=std::collections::HashSet::new();
            for a in attachments {name(&a.name)?;bounded(&a.source,256)?;bounded(&a.media_type,256)?;
                if !seen.insert(&a.name){return Err(Invalid("duplicate attachment"));}
                if let Some(t)=&a.transformations {for t in t {bounded(t,256)?;}}
            }
        }
        Ok(())
    }
}
impl Validate for Evidence {
    fn validate(&self)->Result<(),Invalid>{
        if self.version!=VERSION{return Err(Invalid("unsupported reporting version"));}
        uuid(&self.report_id)?;name(&self.name)?;
        let bytes=STANDARD.decode(&self.data_base64).map_err(|_|Invalid("invalid evidence base64"))?;
        if bytes.is_empty()||bytes.len()>CHUNK_BYTES || self.offset.checked_add(bytes.len() as u64).is_none(){return Err(Invalid("invalid evidence range"));}
        Ok(())
    }
}
impl Validate for EvidenceEnd {
    fn validate(&self)->Result<(),Invalid>{
        if self.version!=VERSION{return Err(Invalid("unsupported reporting version"));}
        uuid(&self.report_id)?;name(&self.name)?;
        if self.sha256.len()!=64||!self.sha256.bytes().all(|b|b.is_ascii_digit()||matches!(b,b'a'..=b'f')){return Err(Invalid("invalid evidence digest"));}
        if self.source_complete && self.ended_by!=EndedBy::Eof {return Err(Invalid("inconsistent source coverage"));}
        Ok(())
    }
}
impl Validate for Frame {fn validate(&self)->Result<(),Invalid>{match self{Self::Report(r)=>r.validate(),Self::Evidence(r)=>r.validate(),Self::End(r)=>r.validate()}}}
pub fn schema()->Value {crate::schemas::generated::<Frame>()}

/// Header schema for owner-specific projections; stream discovery uses schema().
pub fn header_schema()->Value {crate::schemas::generated::<Report>()}
pub fn component_schema(component:&str)->Value {let mut schema=header_schema();schema["properties"]["component"]=serde_json::json!({"const":component});schema}
