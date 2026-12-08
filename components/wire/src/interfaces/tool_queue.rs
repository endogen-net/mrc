//! Host submission Queue tools. No database access or independent drain logic.
pub use super::tool_runtime::{
    CLEANUP_SECONDS, DELIVERY_SECONDS, MAX_REQUEST, MAX_RESPONSE, Operation,
};
use crate::validation::{Invalid, Validate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub const COMPONENT: &str = "mrc-tool-queue";
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateInput {#[serde(default)] pub name:Option<String>}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionsInput {pub queue_ids:Vec<String>}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameInput {pub queue_id:String,pub name:Option<String>,pub expected_revision:i64}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveInput {
 pub source_queue_id:String,
 pub destination_queue_id:String,
 pub selection:super::queue::TransferSelection,
 pub destination_policy:super::queue::DestinationPolicy,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddInput {
    pub queue_id:String,
    #[serde(flatten)] pub submission:super::tool_runtime::SubmitInput,
}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartInput {pub queue_id:String,pub session_id:String}
#[derive(Serialize,Deserialize,JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueueInput {
    pub queue_id: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListInput {
    pub queue_id: String,
    #[serde(default)]
    #[schemars(range(min = 0))]
    pub after_number: i64,
    #[serde(default = "super::host::queue_page_limit")]
    #[schemars(range(min = 1, max = 100))]
    pub limit: usize,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NumberInput {
    pub queue_id: String,
    #[schemars(range(min = 1))]
    pub number: i64,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteInput {
    pub queue_id: String,
    #[schemars(range(min = 1))]
    pub number: i64,
    /// Host session required only for interrupted recording acknowledgement.
    #[serde(default)]
    pub session_id: Option<String>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditInput {
    pub queue_id: String,
    #[schemars(range(min = 1))]
    pub number: i64,
    pub prompt: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutostartInput {
    pub queue_id: String,
    pub on: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadInput {
    pub queue_id: String,
    pub invocation_id: crate::TraceId,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "read_bytes")]
    pub max_bytes: usize,
}
fn read_bytes() -> usize {
    65536
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", content = "input")]
pub enum Action {
    #[serde(rename = "queue_create")]
    Create(CreateInput),
    #[serde(rename="queue_collections")]
    Collections(CollectionsInput),
    #[serde(rename="queue_rename")]
    Rename(RenameInput),
    #[serde(rename="queue_move")]
    Move(MoveInput),
    #[serde(rename="queue_clear")]
    Clear(QueueInput),
    #[serde(rename = "queue_add")]
    Add(AddInput),
    #[serde(rename = "queue_list")]
    List(ListInput),
    #[serde(rename = "queue_read")]
    Read(ReadInput),
    #[serde(rename = "queue_edit")]
    Edit(EditInput),
    #[serde(rename = "queue_delete")]
    Delete(DeleteInput),
    #[serde(rename = "queue_restore")]
    Restore(NumberInput),
    #[serde(rename = "queue_start")]
    Start(StartInput),
    #[serde(rename = "queue_stop")]
    Stop(QueueInput),
    #[serde(rename = "queue_autostart")]
    Autostart(AutostartInput),
}
impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Create(_) => "queue_create",
            Self::Collections(_) => "queue_collections",
            Self::Rename(_) => "queue_rename",
            Self::Move(_) => "queue_move",
            Self::Clear(_) => "queue_clear",
            Self::Add(_) => "queue_add",
            Self::List(_) => "queue_list",
            Self::Read(_) => "queue_read",
            Self::Edit(_) => "queue_edit",
            Self::Delete(_) => "queue_delete",
            Self::Restore(_) => "queue_restore",
            Self::Start(_) => "queue_start",
            Self::Stop(_) => "queue_stop",
            Self::Autostart(_) => "queue_autostart",
        }
    }

    pub fn queue_id(&self) -> Option<&str> {
        Some(match self {
            Self::Create(_) => return None,
            Self::Collections(_) => return None,
            Self::Rename(i) => &i.queue_id,
            Self::Move(i) => &i.source_queue_id,
            Self::Clear(i) => &i.queue_id,
            Self::Add(i) => &i.queue_id,
            Self::Start(i) => &i.queue_id,
            Self::Stop(i) => &i.queue_id,
            Self::Delete(i) => &i.queue_id,
            Self::Restore(i) => &i.queue_id,
            Self::Edit(i) => &i.queue_id,
            Self::List(i) => &i.queue_id,
            Self::Read(i) => &i.queue_id,
            Self::Autostart(i) => &i.queue_id,
        })
    }
    pub fn is_write(&self) -> bool {
        !matches!(self, Self::List(_) | Self::Read(_) | Self::Collections(_))
    }
}
impl Validate for Action {
    fn validate(&self) -> Result<(), Invalid> {
        if let Self::Add(i)=self {i.submission.validate()?;}
        if let Some(id)=self.queue_id(){super::state::identifier(id)?;}
        if let Self::Start(i)=self{super::state::identifier(&i.session_id)?;}
        if let Self::Delete(i)=self{if let Some(id)=&i.session_id{super::state::identifier(id)?;}}
        match self {
            Self::Create(i)=>super::queue::collection_name(i.name.as_deref())?,
            Self::Collections(i)=>{if i.queue_ids.is_empty()||i.queue_ids.len()>64{return Err(Invalid("invalid collection lookup"));}for id in &i.queue_ids{super::state::identifier(id)?;}},
            Self::Rename(i)=>{super::queue::collection_name(i.name.as_deref())?;if i.expected_revision<0||i.expected_revision==i64::MAX{return Err(Invalid("invalid collection revision"));}},
            Self::Move(i)=>{super::state::identifier(&i.destination_queue_id)?;i.selection.validate()?;},
            Self::List(i) => super::host::validate_queue_page(i.after_number, i.limit)?,
            Self::Delete(i) if i.number < 1 => {
                return Err(Invalid("invalid queue number"));
            }
            Self::Restore(i) if i.number < 1 => {
                return Err(Invalid("invalid queue number"));
            }
            Self::Edit(i)
                if i.number < 1 || i.prompt.trim().is_empty() || i.prompt.len() > 512 * 1024 =>
            {
                return Err(Invalid("invalid queue edit"));
            }
            Self::Read(i)
                if i.offset > super::host::MAX_REQUEST || !(1..=65536).contains(&i.max_bytes) =>
            {
                return Err(Invalid("invalid queue read bounds"));
            }
            _ => {}
        }
        Ok(())
    }
}
pub fn schema_definitions(client: bool) -> Vec<(&'static str, Value, Value, &'static str)> {
    let config = if client {
        crate::schemas::generated::<super::tool_runtime::ClientConfig>()
    } else {
        crate::schemas::generated::<super::tool_runtime::ToolConfig>()
    };
    vec![
        ("queue_create",crate::schemas::generated::<CreateInput>(),config.clone(),"Queue-owned independent data operation, hosted by the configured Host endpoint. Create an independent Queue collection with its own UUID and optional name; does not associate it with a Goal or start execution. Retain the returned ID; do not retry uncertain admission."),
        ("queue_collections",crate::schemas::generated::<CollectionsInput>(),config.clone(),"Queue-owned independent data operation, hosted by the configured Host endpoint. Read metadata and live-item counts for 1–64 explicit collection IDs. Names are Queue-owned, not globally unique; does not discover Goal associations."),
        ("queue_rename",crate::schemas::generated::<RenameInput>(),config.clone(),"Queue-owned independent data operation, hosted by the configured Host endpoint. Rename a collection using its observed metadata revision; null removes the name. Does not change its ID or Goal associations. Do not retry uncertain mutation."),
        ("queue_move",crate::schemas::generated::<MoveInput>(),config.clone(),"Queue-owned independent data operation, hosted by the configured Host endpoint. Atomically transfer all or selected pending, unreserved items between explicit collections, preserving identity/settings/source order. require_empty rejects an occupied destination; append explicitly permits it. Any blocker rejects the batch without changes. Does not start idle work or change autostart; an already draining destination may execute appended work. Never substitute append or retry an uncertain mutation."),
        ("queue_clear",crate::schemas::generated::<QueueInput>(),config.clone(),"Queue-owned independent data operation, hosted by the configured Host endpoint. Atomically clear a collection only when every live item is pending and unreserved. Keeps collection identity/name and Goal associations; does not cancel work or delete State history. Full clear is not restorable. Do not retry uncertain mutation."),
        (
            "queue_add",
            crate::schemas::generated::<AddInput>(),
            config.clone(),
            "Runtime composition using Host admission and Queue storage; independent configured endpoint, explicit collection target. Enqueue an ordinary model-attributed submission for a collection. Does not start work or change autostart. Do not retry an uncertain acknowledgement.",
        ),
        (
            "queue_list",
            crate::schemas::generated::<ListInput>(),
            config.clone(),
            "Host-owned independent status query at the configured endpoint; explicit collection target. Inspect Host Queue state, autostart, stable item numbers, bounded prompt previews and unresolved work. Does not extract items. When more is true, pass the last returned item position as after_number. Defaults to 16 items; maximum 100. Complete original content is available via queue_read.",
        ),
        (
            "queue_read",
            crate::schemas::generated::<ReadInput>(),
            config.clone(),
            "Queue-owned independent data query, hosted by the configured Host endpoint; explicit item target. Read retained submission or handoff bytes by invocation ID and byte offset. Bounded read; bytes may split UTF-8 or JSON. Concatenate before parsing.",
        ),
        (
            "queue_edit",
            crate::schemas::generated::<EditInput>(),
            config.clone(),
            "Submit-owned independent preparation and guarded Host replacement; explicit collection/item target. Edit only a pending item's prompt, preserving its selections and stable number.",
        ),
        (
            "queue_delete",
            crate::schemas::generated::<DeleteInput>(),
            config.clone(),
            "Submit-owned independent recovery composition; explicit collection/item target. Soft-delete an item after required interrupted State recording acknowledgement. Running/stopping items cannot be deleted. Tombstones clear when the queue becomes empty.",
        ),
        (
            "queue_restore",
            crate::schemas::generated::<NumberInput>(),
            config.clone(),
            "Queue-owned independent data mutation hosted by the configured Host endpoint. Restore a deleted item at its original number and position without starting it; recovery references remain intact.",
        ),
        (
            "queue_start",
            crate::schemas::generated::<StartInput>(),
            config.clone(),
            "Submit-owned independent preparation followed by Host-owned draining; explicit collection/session targets. Start pending or interrupted work through ordinary admission. Preserves autostart; cannot duplicate running/stopping work.",
        ),
        (
            "queue_stop",
            crate::schemas::generated::<QueueInput>(),
            config.clone(),
            "Submit-owned independent composition over Host drain policy and exact Run steering. Disable autostart and request a graceful handoff for the queued activity. Does not interrupt tools. Acknowledgement is not settlement; inspect queue_list and diagnostics.",
        ),
        (
            "queue_autostart",
            crate::schemas::generated::<AutostartInput>(),
            config,
            "Host-owned independent scheduling policy at the configured endpoint; explicit collection target. Set continuation after the current queued task. Enabling while idle does not start execution; disabling lets the current task finish.",
        ),
    ]
}
pub struct Request;
impl Request {
    pub fn parse(raw: Value) -> Result<super::tool_runtime::Request, Invalid> {
        let name = raw.get("operation").and_then(Value::as_str).unwrap_or("");
        if name != "describe_tools"
            && !schema_definitions(false)
                .iter()
                .any(|(n, _, _, _)| *n == name)
        {
            return Err(Invalid("unknown queue tool operation"));
        }
        super::tool_runtime::Request::parse(raw, false)
    }
}
pub fn request_schema() -> Value {
    json!({"oneOf":schema_definitions(false).into_iter().map(|(op,input,config,_)|{
 let mut s=crate::schemas::generated::<crate::tools::Request>();s["properties"]["operation"]=json!({"const":op});s["properties"]["input"]=input;s["properties"]["config"]=config;s
}).chain(std::iter::once({let mut s=crate::schemas::generated::<crate::tools::Request>();s["properties"]["operation"]=json!({"const":"describe_tools"});s["properties"]["input"]=crate::schemas::generated::<super::tool_runtime::Empty>();s["properties"]["config"]=crate::schemas::generated::<super::tool_runtime::Empty>();s})).collect::<Vec<_>>()})
}
pub fn response_schema() -> Value {
    super::tool_runtime::response_schema()
}

#[cfg(test)]
mod pagination_tests {
    use super::*;
    #[test]
    fn collection_creation_has_no_identity_and_start_requires_session() {
        let create:Action=serde_json::from_value(json!({"operation":"queue_create","input":{}})).unwrap();
        create.validate().unwrap();assert_eq!(create.queue_id(),None);
        let start:Action=serde_json::from_value(json!({"operation":"queue_start","input":{"queue_id":"collection","session_id":"session"}})).unwrap();
        start.validate().unwrap();assert_eq!(start.queue_id(),Some("collection"));
        for input in [json!({"queue_id":"collection"}),json!({"goal_id":"organizer","session_id":"session"})] {
            assert!(serde_json::from_value::<Action>(json!({"operation":"queue_start","input":input})).is_err());
        }
    }
    #[test]
    fn add_flattens_ordinary_submission_with_separate_collection() {
        let add:Action=serde_json::from_value(json!({"operation":"queue_add","input":{"queue_id":"collection","prompt":"hello","runtime":"explicit"}})).unwrap();
        add.validate().unwrap();assert_eq!(add.queue_id(),Some("collection"));
        let Action::Add(input)=add else{panic!("add")};
        assert_eq!(input.submission.prompt,"hello");assert_eq!(input.submission.runtime.as_deref(),Some("explicit"));
    }
    #[test]
    fn list_pages_have_shared_bounds_and_no_effects() {
        let parse = |input| serde_json::from_value::<Action>(json!({"operation":"queue_list","input":input})).unwrap();
        let action = parse(json!({"queue_id":"goal"}));
        action.validate().unwrap();
        assert!(!action.is_write());
        let Action::List(i) = action else { panic!("list"); };
        assert_eq!((i.after_number, i.limit), (0, 16));
        for (after, limit, valid) in [(16,100,true),(i64::MAX,1,true),(-1,16,false),(0,0,false),(0,101,false)] {
            assert_eq!(parse(json!({"queue_id":"goal","after_number":after,"limit":limit})).validate().is_ok(), valid);
            let request = super::super::host::Request {
                protocol: super::super::host::HostProtocol::MrcHost,
                version: super::super::host::VERSION,
                request_id: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
                trace_id: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
                command: super::super::host::Command::QueueStatus {queue_id:"goal".into(),after_number:after,limit},
            };
            assert_eq!(request.validate().is_ok(), valid);
        }
    }
}
