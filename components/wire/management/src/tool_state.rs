//! Model access to State history and independent scope allocation. Storage and history semantics remain State-owned.
use serde::Deserialize;
use schemars::JsonSchema;
use serde_json::{Value,json};
use crate::validation::{Invalid,Validate};
use super::state::{self,Actor};
pub const COMPONENT:&str="mrc-tool-state";
pub const MAX_REQUEST:usize=1_048_576;
pub const MAX_RESPONSE:usize=16_777_216;
pub const CLEANUP_SECONDS:u64=2;
pub const DELIVERY_SECONDS:u64=5;
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty{}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryIndexInput {
 pub scope_id:String,
 #[serde(default)] #[schemars(range(min=0))] pub after_ordinal:i64,
 pub through_ordinal:Option<i64>,pub offset:Option<usize>,pub actor:Option<Actor>,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryInput {
 pub scope_id:String,
 #[serde(default)] #[schemars(range(min=0))] pub after_ordinal:i64,
 pub through_ordinal:Option<i64>,pub actor:Option<Actor>,
 #[serde(default="limit")] #[schemars(range(min=1,max=100))] pub limit:usize,
 #[serde(default)] pub full:bool,
 #[serde(default)] pub include_evidence:bool,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InteractionInput {#[serde(default)] pub full:bool,pub interaction_id:String,pub scope_id:Option<String>,#[serde(default)] pub include_evidence:bool}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraceInput {pub trace_id:crate::TraceId,pub after_id:Option<String>,#[serde(default="limit")] #[schemars(range(min=1,max=100))] pub limit:usize}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectInput {pub interaction_id:String,pub scope_id:Option<String>}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChunkInput {
 pub interaction_id:String,pub scope_id:Option<String>,pub field:state::InteractionField,
 #[schemars(length(min=64,max=64),pattern("^[0-9a-f]{64}$"))] pub expected_version:String,
 #[serde(default)] #[schemars(range(max=9223372036854775806u64))] pub offset:u64,
 #[serde(default="chunk_limit")] #[schemars(range(min=1,max=65536))] pub max_bytes:usize,
}
fn chunk_limit()->usize{65536}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryListInput {
 pub scope_id:String,
 #[serde(default)] #[schemars(range(min=0))] pub after_ordinal:i64,
 pub through_ordinal:Option<i64>,pub actor:Option<Actor>,
 #[serde(default="limit")] #[schemars(range(min=1,max=100))] pub limit:usize,
}
fn limit()->usize{16}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StateConfig {
 /// Path on the Gate/State machine, never supplied by model arguments.
 pub database_path:String,
 /// Optional caller execution budget; omission/null means no duration limit.
 #[serde(default)] #[schemars(range(min=1))] pub timeout_seconds:Option<u64>,
}
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub runtime_gate:super::runtime_gate::Binding,pub state:StateConfig}
pub struct AbsolutePath(pub String);
pub struct Request {pub trace_id:crate::TraceId,pub request_id:Option<String>,pub operation:Operation,pub output_targets:Vec<crate::output::Target>,pub result_delivery:crate::output::ResultDelivery}
pub enum Operation {Describe,State(state::Operation,Config)}
fn projection(full:bool,evidence:bool)->state::HistoryProjection {
 if full || evidence {state::HistoryProjection::Full} else {state::HistoryProjection::ConversationV1}
}
impl Operation {
 pub fn schema_definitions()->Vec<(&'static str,Value,Value,&'static str)>{
  let cfg=crate::schemas::generated::<Config>();
  vec![
   ("describe_tools",crate::schemas::generated::<Empty>(),crate::schemas::generated::<Empty>(),"Describe tools without storage access."),
   ("scope_create",crate::schemas::generated::<Empty>(),cfg.clone(),"Allocate a fresh State-owned UUID history scope independently of Goals. Does not create a Goal, session, queue, or history record. Existing scope history remains usable without allocation."),
   ("state_history_index",crate::schemas::generated::<HistoryIndexInput>(),cfg.clone(),"Read history count and an optional offset reference in a scope. Pin subsequent reads to returned through_ordinal. Does not record or settle interactions."),
   ("state_history_read",crate::schemas::generated::<HistoryInput>(),cfg.clone(),"Read conversations by scope. Page with next_after_ordinal and through_ordinal. full returns original interactions with tool exchanges. include_evidence requests full records plus receipts."),
   ("state_interaction_get",crate::schemas::generated::<InteractionInput>(),cfg.clone(),"Read a conversation by ID. full returns the original record with tool exchanges. include_evidence adds receipts and implies full. Pending does not establish liveness."),
   ("state_history_list",crate::schemas::generated::<HistoryListInput>(),cfg.clone(),"List lightweight interaction metadata without content or evidence. Continue with next_after_ordinal and pin through_ordinal. Use versions and field byte lengths for bounded interaction reads. Individual interactions may still change."),
   ("state_trace_list",crate::schemas::generated::<TraceInput>(),cfg.clone(),"Find lightweight interaction metadata by exact admission trace. Continue with next_after_id. Does not load conversation or evidence. Empty results do not prove execution never occurred."),
   ("state_interaction_calls",crate::schemas::generated::<state::CallQuery>(),cfg.clone(),"Find earlier operations without replay. Omit interaction_id for delivered results of this Run or use a recorded ID. Filter tool, literal contains in arguments, call_id or inclusive call numbers from/through. Open arguments/result, changes reported by file tools, or coverage by version (optional exact path for changes/coverage). Page with next_from as from and unchanged through_items. A recorded delivery alone cannot prove success."),
   ("state_interaction_inspect",crate::schemas::generated::<InspectInput>(),cfg.clone(),"Inspect one interaction's metadata, opaque version and JSON-field byte lengths, without loading retained payloads. A version is not a content checksum or proof of process settlement."),
   ("state_interaction_read",crate::schemas::generated::<ChunkInput>(),cfg.clone(),"Read exact retained JSON field bytes in bounded base64 chunks using expected_version from inspect/list. Continue with next_offset; join bytes before decoding UTF-8/JSON. Changed interactions reject with conflict; inspect again and restart reconstruction, never silently mix versions. Does not retain a frozen snapshot."),
   ("state_trace_read",crate::schemas::generated::<TraceInput>(),cfg,"Read full interactions with evidence for a trace. For large records use state_trace_list and state_interaction_read. Page via next_after_id."),
  ]
 }
}
impl Request {
 pub fn parse(raw:Value)->Result<Self,Invalid>{
  let e:crate::tools::Request=serde_json::from_value(raw).map_err(|_|Invalid("invalid State tool envelope"))?;
  crate::validation::Validate::validate(&e)?;
  let operation=if e.operation=="describe_tools" {
   serde_json::from_value::<Empty>(e.input).map_err(|_|Invalid("invalid discovery"))?;
   serde_json::from_value::<Empty>(e.config).map_err(|_|Invalid("invalid discovery"))?;
   Operation::Describe
  }else{
   let cfg:Config=serde_json::from_value(e.config).map_err(|_|Invalid("invalid State tool config"))?;
   cfg.runtime_gate.validate()?;super::invocation::absolute(&cfg.state.database_path)?;
   super::runtime_gate::validate_timeout(cfg.state.timeout_seconds)?;
   use state::Operation as S;
   let op=match e.operation.as_str(){
    "scope_create"=>{serde_json::from_value::<Empty>(e.input).map_err(|_|Invalid("invalid scope create input"))?;S::ScopeCreate{}},
    "state_history_index"=>{let i:HistoryIndexInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid history index input"))?;S::HistoryIndex{scope_id:i.scope_id,after_ordinal:i.after_ordinal,through_ordinal:i.through_ordinal,offset:i.offset,actor:i.actor}},
    "state_history_read"=>{let i:HistoryInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid history input"))?;if i.limit>100{return Err(Invalid("State tool page limit is 100"));}S::HistoryRead{scope_id:i.scope_id,after_ordinal:i.after_ordinal,through_ordinal:i.through_ordinal,limit:i.limit,include_evidence:i.include_evidence,actor:i.actor,projection:projection(i.full,i.include_evidence)}},
    "state_interaction_get"=>{let i:InteractionInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid interaction input"))?;S::InteractionGet{projection:projection(i.full,i.include_evidence),interaction_id:i.interaction_id,scope_id:i.scope_id,include_evidence:i.include_evidence}},
    "state_history_list"=>{let i:HistoryListInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid history list input"))?;if i.limit>100{return Err(Invalid("State tool page limit is 100"));}S::HistoryList{scope_id:i.scope_id,after_ordinal:i.after_ordinal,through_ordinal:i.through_ordinal,limit:i.limit,actor:i.actor}},
    "state_trace_list"=>{let i:TraceInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid trace list input"))?;if i.limit>100{return Err(Invalid("State tool page limit is 100"));}S::TraceList{trace_id:i.trace_id,after_id:i.after_id,limit:i.limit}},
    "state_interaction_calls"=>S::InteractionCalls{query:serde_json::from_value(e.input).map_err(|_|Invalid("invalid call selection"))?},
    "state_interaction_inspect"=>{let i:InspectInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid interaction inspect input"))?;S::InteractionInspect{interaction_id:i.interaction_id,scope_id:i.scope_id}},
    "state_interaction_read"=>{let i:ChunkInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid interaction read input"))?;S::InteractionRead{interaction_id:i.interaction_id,scope_id:i.scope_id,field:i.field,expected_version:i.expected_version,offset:i.offset,max_bytes:i.max_bytes}},
    "state_trace_read"=>{let i:TraceInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid trace input"))?;if i.limit>100{return Err(Invalid("State tool page limit is 100"));}S::TraceRead{trace_id:i.trace_id,after_id:i.after_id,limit:i.limit}},
    _=>return Err(Invalid("unknown State tool operation")),
   };
   op.validate()?;Operation::State(op,cfg)
  };
  Ok(Self{trace_id:e.trace_id,request_id:e.request_id,operation,output_targets:e.output_targets,result_delivery:e.result_delivery})
 }
}
pub fn request_schema()->Value{json!({"oneOf":Operation::schema_definitions().into_iter().map(|(op,input,config,_)|{
 let mut s=crate::schemas::request();s["properties"]["operation"]=json!({"const":op});s["properties"]["input"]=input;s["properties"]["config"]=config;s
}).collect::<Vec<_>>()})}
#[derive(serde::Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RejectedResult {pub result_complete:bool,pub error:crate::tools::OperationError}
#[derive(serde::Serialize,JsonSchema)]
pub struct Conversation {
 pub created_at:String,
 #[serde(skip_serializing_if="Option::is_none")] pub facts:Option<mrc_wire_session::run::InteractionFacts>,
 #[serde(skip_serializing_if="Option::is_none")] pub trace_id:Option<crate::TraceId>,
 #[serde(skip_serializing_if="Vec::is_empty")] pub steering:Vec<SteeringPosition>,
 pub id:String,pub scope_id:Option<String>,pub ordinal:Option<i64>,pub actor:Actor,
 pub lifecycle:state::Lifecycle,pub outcome:Option<state::Outcome>,
 pub prompts:Vec<String>,pub answer:Option<String>,
 #[serde(skip_serializing_if="std::ops::Not::not")] pub incomplete:bool,
 #[serde(skip_serializing_if="std::ops::Not::not")] pub refusal:bool,
}
#[derive(JsonSchema,serde::Serialize)]
pub struct SteeringPosition {pub prompt_number:usize,pub after_calls:usize}
#[derive(JsonSchema,serde::Serialize)]
pub struct ConversationPage {
 pub scope_id:String,pub entries:Vec<Conversation>,pub through_ordinal:i64,pub next_after_ordinal:Option<i64>
}
#[derive(JsonSchema,serde::Serialize)]
pub struct ConversationResult {pub interaction:Conversation}
pub fn response_schema()->Value{
 let mut s=state::response_schema();s["x-mrc-operation-rejection"]=crate::schemas::generated::<RejectedResult>();
 let results=s["x-mrc-operation-results"].as_object_mut().expect("State results");
 results.retain(|k,_|matches!(k.as_str(),"scope_create"|"history_index"|"history_read"|"interaction_get"|"trace_read"|"history_list"|"trace_list"|"interaction_inspect"|"interaction_read"|"interaction_calls"));
 results.insert("interaction_get".into(),json!({"anyOf":[results["interaction_get"],crate::schemas::generated::<ConversationResult>()]}));
 results.insert("history_read".into(),json!({"anyOf":[results["history_read"],crate::schemas::generated::<ConversationPage>()]}));
 let mapped=std::mem::take(results).into_iter().map(|(k,v)|(if k=="scope_create"{k}else{format!("state_{k}")},v)).collect();*results=mapped;s
}
