//! Public read products. Original report/evidence and observer facts keep their
//! existing contracts; these types describe archive retention, not task success.
use super::{Descriptor,Operation,Settle,READ_BYTES};
use crate::{report,validation::{Invalid,Validate}};
use serde::{Deserialize,Serialize};
use schemars::JsonSchema;
use serde_json::Value;

#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportSummary {
    #[schemars(range(min=1))] pub sequence:u64,
    #[schemars(with="crate::TraceId")] pub report_id:String,
    #[schemars(with="crate::TraceId")] pub observation_id:String,
    pub level:report::Level,
    #[schemars(regex(pattern="^[a-z][a-z0-9_]*$"),length(min=1,max=256))] pub code:String,
    pub timestamp_ms:i64,
    pub identity_conflict:bool,
}
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListResult {
    #[schemars(length(max=100))] pub reports:Vec<ReportSummary>,
    pub next_after:u64,
}
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachmentStatus {
    #[schemars(regex(pattern="^[A-Za-z0-9_.-]+$"),length(min=1,max=128))] pub name:String,
    pub bytes_received:u64,
    pub valid:bool,
    /// All emitted frames received with a valid end; not source completeness.
    pub report_complete:bool,
    #[serde(deserialize_with="Option::deserialize")] #[schemars(required)]
    pub end:Option<report::EvidenceEnd>,
}
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StorageStatus {
    pub durable_through:u64,
    /// Null until the observer submits settlement. Process facts remain observer-owned.
    #[serde(deserialize_with="Option::deserialize")] #[schemars(required)]
    pub settlement:Option<Settle>,
}
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetResult {
    pub header:report::Report,
    #[schemars(range(min=1))] pub sequence:u64,
    #[schemars(with="crate::TraceId")] pub observation_id:String,
    pub attachments:Vec<AttachmentStatus>,
    pub storage:StorageStatus,
}
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParsingDefect {
    #[schemars(range(min=1))] pub sequence:u64,
    pub offset:u64,
    #[schemars(regex(pattern="^[a-z][a-z0-9_]*$"),length(min=1,max=256))] pub code:String,
}
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationResult {
    #[schemars(with="crate::TraceId")] pub observation_id:String,
    pub descriptor:Descriptor,
    pub durable_through:u64,
    #[serde(deserialize_with="Option::deserialize")] #[schemars(required)]
    pub settlement:Option<Settle>,
    #[schemars(length(max=100))] pub defects:Vec<ParsingDefect>,
    pub next_after:u64,
}
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RawResult {
    #[schemars(with="crate::TraceId")] pub observation_id:String,
    pub offset:u64,
    #[schemars(length(max=1_398_104),extend("contentEncoding"="base64","x-mrc-decoded-max-bytes"=READ_BYTES))]
    pub data_base64:String,
    pub next_offset:u64,
}
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvidenceResult {
    #[schemars(with="crate::TraceId")] pub report_id:String,
    #[schemars(regex(pattern="^[A-Za-z0-9_.-]+$"),length(min=1,max=128))] pub attachment:String,
    pub offset:u64,
    #[schemars(length(max=1_398_104),extend("contentEncoding"="base64","x-mrc-decoded-max-bytes"=READ_BYTES))]
    pub data_base64:String,
    pub next_offset:u64,
}

/// No new on-wire tag: the requested operation determines the existing shape.
#[derive(Debug,Clone,Serialize,Deserialize,JsonSchema)]
#[serde(untagged)]
pub enum QueryResult {
    List(ListResult),Get(GetResult),Observation(ObservationResult),Raw(RawResult),Evidence(EvidenceResult),
}
impl QueryResult {
    /// Decode the particular operation, then validate acquired facts and correlation.
    /// Does not interpret producer payloads or application outcomes.
    pub fn parse_for(op:&Operation,value:Value)->Result<Self,Invalid>{
        let bad=|_|Invalid("invalid Error query result shape");
        let result=match op {
            Operation::List(_)=>Self::List(serde_json::from_value(value).map_err(bad)?),
            Operation::Get(_)=>Self::Get(serde_json::from_value(value).map_err(bad)?),
            Operation::GetObservation(_)=>Self::Observation(serde_json::from_value(value).map_err(bad)?),
            Operation::ReadRaw(_)=>Self::Raw(serde_json::from_value(value).map_err(bad)?),
            Operation::ReadEvidence(_)=>Self::Evidence(serde_json::from_value(value).map_err(bad)?),
            _=>return Err(Invalid("Error query operation required")),
        };
        result.validate_for(op)?;Ok(result)
    }
    pub fn validate_for(&self,op:&Operation)->Result<(),Invalid>{
        let bad=Invalid("Error query result identity or range mismatch");
        match (self,op) {
            (Self::List(r),Operation::List(q))=>{
                if r.reports.len()>q.limit{return Err(bad);}
                let mut after=q.after;
                for row in &r.reports {
                    report::uuid(&row.report_id)?;report::uuid(&row.observation_id)?;report::owner_code(&row.code)?;
                    if row.sequence<=after || q.report_id.as_ref().is_some_and(|id|id!=&row.report_id)
                        || q.observation_id.as_ref().is_some_and(|id|id!=&row.observation_id)
                        || q.level.is_some_and(|v|v!=row.level) || q.code.as_ref().is_some_and(|v|v!=&row.code)
                        || q.since_ms.is_some_and(|v|row.timestamp_ms<v){return Err(bad);}
                    after=row.sequence;
                }
                if r.next_after!=after{return Err(bad);}
            },
            (Self::Get(r),Operation::Get(q))=>{
                r.header.validate()?;report::uuid(&r.observation_id)?;
                if r.header.report_id!=q.report_id || r.sequence==0{return Err(bad);}
                retention(&r.storage.settlement,&r.observation_id,r.storage.durable_through)?;
                let declared=r.header.attachments.as_deref().unwrap_or(&[]);
                if r.attachments.len()!=declared.len(){return Err(bad);}
                let mut names=std::collections::HashSet::new();
                for a in &r.attachments {
                    if !names.insert(&a.name) || !declared.iter().any(|d|d.name==a.name)
                        || a.report_complete!=(a.valid&&a.end.is_some()){return Err(bad);}
                    if let Some(end)=&a.end {
                        end.validate()?;
                        if end.report_id!=q.report_id || end.name!=a.name
                            || (a.valid&&end.bytes_emitted!=a.bytes_received){return Err(bad);}
                    }
                }
            },
            (Self::Observation(r),Operation::GetObservation(q))=>{
                report::uuid(&r.observation_id)?;r.descriptor.validate()?;
                if r.observation_id!=q.observation_id || r.defects.len()>100{return Err(bad);}
                retention(&r.settlement,&r.observation_id,r.durable_through)?;
                if let Some(descriptor)=r.settlement.as_ref().and_then(|s|s.descriptor.as_ref()) {
                    if serde_json::to_value(descriptor).expect("descriptor")!=serde_json::to_value(&r.descriptor).expect("descriptor"){return Err(bad);}
                }
                let mut after=q.after;
                for defect in &r.defects {
                    report::owner_code(&defect.code)?;
                    if defect.sequence<=after || defect.offset>r.durable_through{return Err(bad);}
                    after=defect.sequence;
                }
                if r.next_after!=after{return Err(bad);}
            },
            (Self::Raw(r),Operation::ReadRaw(q))=>{
                if r.observation_id!=q.observation_id{return Err(bad);}
                bytes(&r.data_base64,r.offset,r.next_offset,q.offset,q.length)?;
            },
            (Self::Evidence(r),Operation::ReadEvidence(q))=>{
                if r.report_id!=q.report_id || r.attachment!=q.attachment{return Err(bad);}
                bytes(&r.data_base64,r.offset,r.next_offset,q.offset,q.length)?;
            },
            _=>return Err(Invalid("Error query result operation mismatch")),
        }Ok(())
    }
}
fn retention(settlement:&Option<Settle>,id:&str,durable:u64)->Result<(),Invalid>{
    if let Some(s)=settlement {
        s.validate()?;
        if s.observation_id!=id || s.observed_bytes<durable{return Err(Invalid("Error retention identity or range mismatch"));}
    }Ok(())
}
fn bytes(data:&str,offset:u64,next:u64,requested:u64,length:usize)->Result<(),Invalid>{
    use base64::Engine;
    let bad=Invalid("Error byte range mismatch");
    if data.len()>READ_BYTES.div_ceil(3)*4{return Err(bad);}
    let bytes=base64::engine::general_purpose::STANDARD.decode(data).map_err(|_|bad)?;
    if bytes.len()>length || bytes.len()>READ_BYTES || offset!=requested || offset.checked_add(bytes.len()as u64)!=Some(next){return Err(bad);}Ok(())
}
/// Operation-indexed discovery, derived from the same types producers/consumers use.
pub fn query_result_schemas()->Value {
    serde_json::json!({
        "list":crate::schemas::generated::<ListResult>(),"get":crate::schemas::generated::<GetResult>(),
        "get_observation":crate::schemas::generated::<ObservationResult>(),
        "read_raw":crate::schemas::generated::<RawResult>(),"read_evidence":crate::schemas::generated::<EvidenceResult>(),
    })
}
pub fn query_response_schema()->Value {
    let mut schema=crate::schemas::generated::<crate::component::Product<QueryResult>>();
    schema["x-mrc-operation-results"]=query_result_schemas();schema
}
