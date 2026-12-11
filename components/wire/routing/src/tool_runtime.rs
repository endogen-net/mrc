//! Host-backed runtime orchestration tool. Shapes only; no service or preparation logic.
use super::{broker, host, invocation, submit};
use crate::{
    TraceId,
    validation::{Invalid, Validate},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

pub const TOOL_COMPONENT: &str = "mrc-tool-runtime";
pub const CLIENT_COMPONENT: &str = "mrc-runtime-client";
pub const MAX_REQUEST: usize = 1_048_576;
pub const MAX_RESPONSE: usize = 16_777_216;
pub const CLEANUP_SECONDS: u64 = 2;
pub const DELIVERY_SECONDS: u64 = 5;
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
/// Trusted configuration; executable paths and identity are never model arguments.
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    /// Trusted client binding, never a submission argument.
    #[serde(default)]
    pub actor_kind: ActorKind,
    pub host_socket_path: String,
    pub broker_socket_path: String,
    pub submit_endpoint: invocation::Endpoint,
    pub submission: submit::Config,
    pub runtime_directory: PathBuf,
    /// Optional public Goal endpoint for Goal-aware client composition only.
    #[serde(default)]
    pub goals: Option<GoalBinding>,
    /// Explicit Host-owned ordering reference supplied by the invoking runtime.
    #[serde(default)]
    pub current_session_id: Option<String>,
    #[serde(default)]
    pub actor_id: String,
    #[serde(default = "timeout")]
    pub timeout_seconds: u64,
    #[serde(default = "broker::default_collection_bytes")]
    pub collection_max_bytes: u64,
}
fn timeout() -> u64 {
    10
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum ActorKind { User, #[default] Model }
impl Validate for ClientConfig {
    fn validate(&self) -> Result<(), Invalid> {
        super::runtime_gate::socket(self.host_socket_path.as_ref())?;
        super::runtime_gate::socket(self.broker_socket_path.as_ref())?;
        invocation::endpoint(&self.submit_endpoint)?;
        if let Some(goals)=&self.goals {
            invocation::endpoint(&goals.endpoint)?;
            goals.config.validate()?;
        }
        if let Some(id) = &self.current_session_id { super::state::identifier(id)?; }
        for e in [
            &self.submission.setup_endpoint,
            &self.submission.consolidate_endpoint,
        ] {
            invocation::endpoint(e)?;
        }
        if let Some(e)=&self.submission.auth_endpoint {invocation::endpoint(e)?;}
        // Per-activity Mailbox bindings are composed by Host at dispatch.
        if let Some(path) = &self.submission.output_broker {
            super::runtime_gate::socket(path)?;
        }
        if !self.runtime_directory.as_os_str().is_empty() && !self.runtime_directory.is_absolute() {
            return Err(Invalid("invalid runtime directory"));
        }
        if self.actor_kind==ActorKind::Model || !self.actor_id.is_empty() {super::state::identifier(&self.actor_id)?;}
        if !(1..=60).contains(&self.timeout_seconds)
            || self.collection_max_bytes == 0
            || self.collection_max_bytes > broker::MAX_COLLECTION_BYTES
        {
            return Err(Invalid("invalid runtime tool limits"));
        }
        Ok(())
    }
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolConfig {
    pub runtime_gate: super::runtime_gate::Binding,
    pub runtime: ClientConfig,
}
pub enum Binding {
    Tool(ToolConfig),
    Client(ClientConfig),
}
impl Binding {
    pub fn config(&self) -> &ClientConfig {
        match self {
            Self::Tool(t) => &t.runtime,
            Self::Client(c) => c,
        }
    }
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalBinding {
    pub endpoint: invocation::Endpoint,
    pub config: super::goal::Config,
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalSubmitInput {
    pub goal: super::goal::Selector,
    pub prompt: String,
}
impl Validate for GoalSubmitInput {
    fn validate(&self)->Result<(),Invalid>{
        self.goal.validate()?;
        if self.prompt.trim().is_empty() || self.prompt.len()>submit::MAX_PROMPT {return Err(Invalid("invalid prompt"));}
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GoalConsolidateInput {
    pub goal: super::goal::Selector,
}
impl Validate for GoalConsolidateInput {
    fn validate(&self) -> Result<(), Invalid> {
        self.goal.validate()
    }
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitInput {
    pub prompt: String,
    /// Runtime profile name. No organizational resource is consulted.
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    /// Optional State history continuity, independent of Host ordering.
    #[serde(default)]
    pub scope_id: Option<String>,
}
impl Validate for SubmitInput {
    fn validate(&self) -> Result<(), Invalid> {
        if self.prompt.trim().is_empty()
            || self.prompt.len() > 512 * 1024
            || self.runtime.is_none()
        {
            return Err(Invalid("prompt and runtime required"));
        }
        if let Some(name) = &self.runtime {
            submit::runtime_reference(name)?;
        }
        for id in [&self.session_id, &self.scope_id].into_iter().flatten() {
            super::state::identifier(id)?;
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Handle {
    pub invocation_id: TraceId,
    pub collection_id: TraceId,
}
impl Handle {
    pub fn target_id(&self) -> String {
        format!("runtime-{}", self.invocation_id)
    }
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HandleInput {
    pub handle: Handle,
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadInput {
    pub handle: Handle,
    #[serde(default)]
    pub offset: u64,
    #[serde(default = "read_bytes")]
    pub max_bytes: u32,
    #[serde(default)]
    pub wait_ms: u32,
}
fn read_bytes() -> u32 {
    65536
}
impl Validate for ReadInput {
    fn validate(&self) -> Result<(), Invalid> {
        if self.max_bytes == 0 || self.max_bytes > 65536 || self.wait_ms > 30000 {
            return Err(Invalid("invalid collected read bounds"));
        }
        Ok(())
    }
}
pub enum Operation {
    Describe,
    Submit(SubmitInput, Binding),
    SubmitGoal(GoalSubmitInput, Binding),
    ConsolidateGoal(GoalConsolidateInput, Binding),
    Read(ReadInput, Binding),
    Release(HandleInput, Binding),
    Queue(super::tool_queue::Action, Binding),
}
impl Operation {
    pub fn schema_definitions(client: bool) -> Vec<(&'static str, Value, Value, &'static str)> {
        let config = if client {
            crate::schemas::generated::<ClientConfig>()
        } else {
            crate::schemas::generated::<ToolConfig>()
        };
        vec![
            ("describe_tools",crate::schemas::generated::<Empty>(),crate::schemas::generated::<Empty>(),"Describe runtime submission tools without contacting services."),
            ("runtime_submit",crate::schemas::generated::<SubmitInput>(),config.clone(),"Submit a prompt through Host using ordinary runtime preparation. Uses configured model identity, never user. Returns an activity/collection handle; work continues after this call. Do not retry an uncertain admission."),
            ("runtime_submit_goal",crate::schemas::generated::<GoalSubmitInput>(),config.clone(),"Submit a prompt to an explicit Goal as a new independent mrcd unit in its associated Host session. Waits behind current work, including consolidation; never steering, cancellation or Queue add. Uses configured model attribution. Goal runtime, tools and context resolve at dispatch. Returns admission/collection facts, not task completion. Requires a configured Goal endpoint and existing session association. Never retry uncertain admission."),
            ("runtime_consolidate_goal",crate::schemas::generated::<GoalConsolidateInput>(),config.clone(),"Request consolidation for an explicit Goal through ordinary Submit as an independent Host unit in its existing associated session. Uses configured model attribution and fresh Goal/runtime settings at dispatch; no conversational prompt, CLI instance, or Queue item. Returns admission and collected-output handles, not consolidation completion or Understanding publication. When targeting the invoking interaction's session, work waits behind it: return instead of awaiting completion in that session. Requires a configured Goal endpoint and existing session association. Never retry uncertain admission."),
            ("runtime_read",crate::schemas::generated::<ReadInput>(),config.clone(),"Read collected Output bytes since a cursor and inspect Host activity status. Optional bounded wait; no output evaluation. Bytes can split JSONL records; concatenate before parsing. Process exit is not application success or proof all final Output arrived."),
            ("runtime_release",crate::schemas::generated::<HandleInput>(),config,"Delete the dedicated collection and receiver after Host confirms process settlement. Does not cancel work; use activity_cancel for cancellation. Release discards collected bytes."),
        ].into_iter().chain(super::tool_queue::schema_definitions(client)).filter(|(n,_,_,_)|!client || *n!="describe_tools").collect()
    }
}
pub struct Request {
    pub trace_id: TraceId,
    pub request_id: Option<String>,
    pub operation: Operation,
    pub output_targets: Vec<crate::output::Target>,
    pub result_delivery: crate::output::ResultDelivery,
}
impl Request {
    pub fn parse(raw: Value, client: bool) -> Result<Self, Invalid> {
        let e: crate::tools::Request =
            serde_json::from_value(raw).map_err(|_| Invalid("invalid runtime tool envelope"))?;
        e.validate()?;
        let operation = if e.operation == "describe_tools" && !client {
            serde_json::from_value::<Empty>(e.input)
                .map_err(|_| Invalid("invalid description input"))?;
            serde_json::from_value::<Empty>(e.config)
                .map_err(|_| Invalid("invalid description config"))?;
            Operation::Describe
        } else {
            let binding = if client {
                Binding::Client(
                    serde_json::from_value(e.config)
                        .map_err(|_| Invalid("invalid runtime client config"))?,
                )
            } else {
                let c: ToolConfig = serde_json::from_value(e.config)
                    .map_err(|_| Invalid("invalid runtime tool config"))?;
                c.runtime_gate.validate()?;
                Binding::Tool(c)
            };
            binding.config().validate()?;
            if !client && binding.config().actor_kind != ActorKind::Model {
                return Err(Invalid("model tools require model attribution"));
            }
            match e.operation.as_str() {
                "runtime_submit_goal" => {
                    let i:GoalSubmitInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal submission input"))?;
                    i.validate()?;
                    if binding.config().goals.is_none(){return Err(Invalid("Goal endpoint not configured"));}
                    Operation::SubmitGoal(i,binding)
                }
                "runtime_consolidate_goal" => {
                    let i:GoalConsolidateInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid Goal consolidation input"))?;
                    i.validate()?;
                    if binding.config().goals.is_none(){return Err(Invalid("Goal endpoint not configured"));}
                    Operation::ConsolidateGoal(i,binding)
                }
                "runtime_submit" => {
                    let i: SubmitInput = serde_json::from_value(e.input)
                        .map_err(|_| Invalid("invalid submission input"))?;
                    i.validate()?;
                    Operation::Submit(i, binding)
                }
                "runtime_read" => {
                    let i: ReadInput = serde_json::from_value(e.input)
                        .map_err(|_| Invalid("invalid read input"))?;
                    i.validate()?;
                    Operation::Read(i, binding)
                }
                "runtime_release" => Operation::Release(
                    serde_json::from_value(e.input)
                        .map_err(|_| Invalid("invalid release input"))?,
                    binding,
                ),
                name if name.starts_with("queue_") => {
                    let action: super::tool_queue::Action =
                        serde_json::from_value(json!({"operation":name,"input":e.input}))
                            .map_err(|_| Invalid("invalid queue input"))?;
                    action.validate()?;
                    Operation::Queue(action, binding)
                }
                _ => return Err(Invalid("unsupported runtime operation")),
            }
        };
        Ok(Self {
            trace_id: e.trace_id,
            request_id: e.request_id,
            operation,
            output_targets: e.output_targets,
            result_delivery: e.result_delivery,
        })
    }
}
/// Products preserve handles even when admission or a later exchange is uncertain.
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<RuntimeFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_collections: Option<Vec<super::queue::Collection>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_change: Option<super::queue::CollectionChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<host::QueueStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_bytes: Option<QueueBytes>,
    pub invocation_id: Option<TraceId>,
    pub handle: Option<Handle>,
    pub activity: Option<host::ActivityInfo>,
    pub collection: Option<broker::CollectionInfo>,
    pub offset: Option<u64>,
    pub next_offset: Option<u64>,
    pub data_base64: Option<String>,
    pub submitted: bool,
    pub released: bool,
    #[serde(default)]
    pub result_complete: bool,
}
impl Default for RuntimeResult {
    fn default() -> Self {
        Self {
            failure: None,
            queue_collections: None,
            queue_change: None,
            queue_id: None,
            queue: None,
            queue_bytes: None,
            invocation_id: None,
            handle: None,
            activity: None,
            collection: None,
            offset: None,
            next_offset: None,
            data_base64: None,
            submitted: false,
            released: false,
            result_complete: true,
        }
    }
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeFailure {pub code:String,pub uncertain:bool}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueueBytes {
    pub invocation_id: TraceId,
    pub offset: usize,
    pub total_bytes: usize,
    pub bytes: Vec<u8>,
    pub handoff: bool,
}
impl Validate for RuntimeResult {
    fn validate(&self) -> Result<(), Invalid> {
        if let Some(collections)=&self.queue_collections {if collections.len()>64{return Err(Invalid("collection response bound"));}for c in collections{c.validate()?;}}
        if let Some(change)=&self.queue_change {change.validate()?;}
        if let Some(id) = &self.queue_id { super::state::identifier(id)?; }
        if let Some(q) = &self.queue {
            q.validate()?;
        }
        if let Some(b) = &self.queue_bytes {
            if b.bytes.len() > 65536
                || b.offset > b.total_bytes
                || b.bytes.len() > b.total_bytes - b.offset
            {
                return Err(Invalid("invalid queue bytes"));
            }
        }
        if self
            .handle
            .as_ref()
            .is_some_and(|h| Some(h.invocation_id) != self.invocation_id)
        {
            return Err(Invalid("invocation handle mismatch"));
        }
        if let Some(a) = &self.activity {
            a.validate()?;
            if self
                .handle
                .as_ref()
                .is_none_or(|h| h.invocation_id != a.invocation_id)
            {
                return Err(Invalid("activity handle mismatch"));
            }
        }
        if let Some(c) = &self.collection {
            c.validate()?;
            if self
                .handle
                .as_ref()
                .is_none_or(|h| h.collection_id != c.collection_id)
            {
                return Err(Invalid("collection handle mismatch"));
            }
        }
        match (&self.data_base64, self.offset, self.next_offset) {
            (None, None, None) => {}
            (Some(data), Some(offset), Some(next)) => {
                use base64::Engine;
                if data.len() > 87384 {
                    return Err(Invalid("collection data bound"));
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|_| Invalid("invalid collection encoding"))?;
                if bytes.len() > 65536
                    || offset.checked_add(bytes.len() as u64) != Some(next)
                    || self
                        .collection
                        .as_ref()
                        .is_none_or(|c| next > c.retained_bytes)
                {
                    return Err(Invalid("collection cursor mismatch"));
                }
            }
            _ => return Err(Invalid("incomplete collection read")),
        }
        if (self.submitted || self.released) && self.handle.is_none() {
            return Err(Invalid("missing operation handle"));
        }
        Ok(())
    }
}
pub fn request_schema(client: bool) -> Value {
    json!({"oneOf":Operation::schema_definitions(client).into_iter().map(|(name,input,config,_)|{
        let mut schema=crate::schemas::generated::<crate::tools::Request>();
        schema["properties"]["operation"]=json!({"const":name});schema["properties"]["input"]=input;schema["properties"]["config"]=config;schema
    }).collect::<Vec<_>>()})
}
pub fn response_schema() -> Value {
    #[derive(Serialize, Deserialize, schemars::JsonSchema)]
    #[serde(untagged)]
    enum ResultData { Runtime(RuntimeResult), Rejected(crate::tools::RejectedResult) }
    crate::schemas::generated::<crate::component::Product<ResultData>>()
}
