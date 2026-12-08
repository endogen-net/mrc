//! Activity tools and their bounded Host service client. No Host implementation.
use crate::validation::{Invalid, Validate};
use crate::TraceId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const TOOL_COMPONENT: &str = "mrc-tool-host";
pub const CLIENT_COMPONENT: &str = "mrc-host-client";
pub const MAX_REQUEST: usize = 1_048_576;
pub const MAX_RESPONSE: usize = 16_777_216;
pub const CLEANUP_SECONDS: u64 = 2;
pub const DELIVERY_SECONDS: u64 = 5;

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListInput {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub after_id: Option<TraceId>,
    #[serde(default = "list_limit")]
    #[schemars(range(min = 1, max = 16))]
    pub limit: usize,
}
fn list_limit() -> usize { super::host::MAX_ACTIVITY_PAGE }

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActivityInput {
    /// Omit only when trusted configuration explicitly binds the current activity.
    #[serde(default)]
    pub invocation_id: Option<TraceId>,
}

/// Explicit target and stable identity for one steering submission.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SteeringInput {
    pub invocation_id: TraceId,
    /// Fresh UUID for new steering; retain it when investigating an uncertain acknowledgement.
    pub submission_id: TraceId,
    #[schemars(length(min = 1, max = 1048576))]
    pub text: String,
}

/// Changes only the invoking activity, identified by its common-envelope trace_id.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReasoningInput {
    pub effort: super::turn::Effort,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    /// Path on the Gate/Host-client machine, never a model argument.
    pub host_socket_path: String,
    #[serde(default)]
    pub current_activity_id: Option<TraceId>,
    #[serde(default = "timeout")]
    #[schemars(range(min = 1, max = 300))]
    pub timeout_seconds: u64,
}
fn timeout() -> u64 { 10 }
impl Validate for ClientConfig {
    fn validate(&self) -> Result<(), Invalid> {
        super::runtime_gate::socket(std::path::Path::new(&self.host_socket_path))?;
        if !(1..=300).contains(&self.timeout_seconds) { return Err(Invalid("invalid Host timeout")); }
        Ok(())
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolConfig {
    pub runtime_gate: super::runtime_gate::Binding,
    pub host: ClientConfig,
}

pub enum Binding { Tool(ToolConfig), Client(ClientConfig) }
impl Binding {
    pub fn host(&self) -> &ClientConfig {
        match self { Self::Tool(c) => &c.host, Self::Client(c) => c }
    }
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnitsInput {pub session_id:String}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolveInput {pub session_id:String,pub expected_interruption:TraceId}
pub enum Operation {
    Service(super::host::Command, ClientConfig),
    OpenSession(Empty, Binding),
    CloseSession(UnitsInput, Binding),
    Units(UnitsInput,Binding),
    Execution(UnitsInput,Binding),
    Resolve(ResolveInput,Binding),
    Describe,
    List(ListInput, Binding),
    Inspect(ActivityInput, Binding),
    Controls(ActivityInput, Binding),
    Cancel(ActivityInput, Binding),
    Steer(SteeringInput, Binding),
    SetReasoning(ReasoningInput, Binding),
}
impl Operation {
    pub fn schema_definitions(client: bool) -> Vec<(&'static str, Value, Value, String)> {
        let config = if client { crate::schemas::generated::<ClientConfig>() } else { crate::schemas::generated::<ToolConfig>() };
        vec![
            ("host_session_open",crate::schemas::generated::<Empty>(),config.clone(),"Create a Host-owned ordering session. Does not prepare or execute work. Retain the returned session ID; never retry uncertain admission."),
            ("host_session_close",crate::schemas::generated::<UnitsInput>(),config.clone(),"Close admission to an idle Host session. Active, waiting or interrupted work prevents closure. Does not cancel or replay work."),
            ("host_session_execution",crate::schemas::generated::<UnitsInput>(),config.clone(),"Inspect the current session unit, running interactions and exact steering target in one Host snapshot."),
            ("host_units",crate::schemas::generated::<UnitsInput>(),config.clone(),"Read Host-local session unit ordering and restart interruption facts. Does not start, replay or resolve work."),
            ("host_resolve_interruption",crate::schemas::generated::<ResolveInput>(),config.clone(),"Explicitly acknowledge a Host session interruption. Abandons the interrupted unit, preserves waiting order, and permits waiting units to dispatch. Does not replay the abandoned unit or certify external work has stopped. Requires deliberate authorization; never retry after an uncertain reply."),
            ("describe_tools", crate::schemas::generated::<Empty>(), crate::schemas::generated::<Empty>(), "Describe activity tools without contacting services."),
            ("activity_list", crate::schemas::generated::<ListInput>(), config.clone(), "List a bounded page of Host activities, optionally filtered by session. Does not choose a current run."),
            ("activity_inspect", crate::schemas::generated::<ActivityInput>(), config.clone(), "Inspect an explicit activity or the trusted current activity, including frozen admission output targets. Targets are not current registrations or proof of availability/delivery. Process settlement is not the application's outcome."),
            ("activity_controls", crate::schemas::generated::<ActivityInput>(), config.clone(), "Read the existing control mailbox of an explicit activity or trusted current activity without consuming, acknowledging or closing it. Returns closed, pending messages and acknowledged submission IDs. Pending means accepted but not acknowledged; Acknowledged means consumed by the mailbox consumer; for Run steering this follows conversation persistence, not provider completion or task success. Reasoning acknowledgement is not proof that the setting has taken effect. Missing or released IDs do not prove non-delivery. One-shot controls release receipt observation after acceptance; their consumed IDs are not retained. Other mailbox facts last only while Host retains the activity."),
            ("activity_steer", crate::schemas::generated::<SteeringInput>(), config.clone(), "Submit steering to an explicit ongoing activity through its existing Host mailbox. Use a fresh submission_id UUID for each new instruction and retain it after an uncertain result; never retry automatically. Acceptance is not application: Run consumes steering at a model boundary, without interrupting an in-flight provider request or tool call. Does not start another interaction. This one-shot call ends future receipt observation after confirmed acceptance, without cancelling pending delivery or claiming consumption/application. Release failure reports known acceptance separately; do not resubmit."),
            ("activity_cancel", crate::schemas::generated::<ActivityInput>(), config.clone(), "Request cancellation of an explicit activity or trusted current activity. Requested is not settled. Cancelling the invoking activity may interrupt this reply; never retry automatically."),
            ("set_reasoning_effort", crate::schemas::generated::<ReasoningInput>(), config, "Request reasoning effort for subsequent model invocations in this run, until changed again. Takes effect at the next invocation boundary, not during the current response or tool execution. May accompany other tool calls, for example requesting higher effort to analyze their results or lower effort after difficult analysis. Does not change future runs. Acceptance is not proof of application; no automatic retry on an uncertain result. This one-shot call ends future receipt observation after confirmed acceptance, without cancelling pending delivery. Release failure preserves known acceptance; do not resubmit."),
        ].into_iter().filter(|(name, _, _, _)| !client || *name != "describe_tools")
        .map(|(name,input,config,description)|{
            let operation=match name{"activity_steer"=>Some("steering"),"set_reasoning_effort"=>Some("set_reasoning_effort"),_=>None};
            let facts=if let Some(operation)=operation {
                let live=super::run::live_description();
                live.capabilities().expect("Run contract").into_iter().find(|c|c.command.operation==operation).expect("Run control").summary()
            }else if name=="describe_tools" {"Adapter discovery; no runtime target or operation effects.".into()}
            else {"Owner: host; access: bin; target: configured Host endpoint and explicit or trusted activity/session resource. Host reply is not application success.".into()};
            (name,input,config,format!("{facts} {description}"))
        }).collect()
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
        let e: crate::tools::Request = serde_json::from_value(raw).map_err(|_| Invalid("invalid activity envelope"))?;
        e.validate()?;
        Self::parse_operation(e, client)
    }
    /// Decode operation-specific input after the caller validates the common envelope.
    pub fn parse_operation(e: crate::tools::Request, client: bool) -> Result<Self, Invalid> {
        // Queue owns its contract even when this adapter routes to Host's store.
        if client && super::queue::submission_requests::<ClientConfig>()["oneOf"].as_array().unwrap().iter()
            .any(|v|v["properties"]["operation"]["const"]==e.operation) {
            let mut input=e.input;
            let object=input.as_object_mut().ok_or(Invalid("invalid Queue input"))?;
            if object.contains_key("operation"){return Err(Invalid("duplicate operation discriminator"));}
            object.insert("operation".into(),e.operation.into());
            let command:super::queue::SubmissionCommand=serde_json::from_value(input).map_err(|_|Invalid("invalid Queue command"))?;
            command.validate()?;
            let config:ClientConfig=serde_json::from_value(e.config).map_err(|_|Invalid("invalid service config"))?;config.validate()?;
            return Ok(Self{trace_id:e.trace_id,request_id:e.request_id,operation:Operation::Service(super::host::Command::QueueData{command},config),
                output_targets:e.output_targets,result_delivery:e.result_delivery});
        }
        if client && super::host::command_requests::<ClientConfig>()["oneOf"].as_array().unwrap().iter()
            .any(|v|v["properties"]["operation"]["const"]==e.operation) {
            let mut input=e.input;
            let object=input.as_object_mut().ok_or(Invalid("invalid service input"))?;
            if object.contains_key("operation"){return Err(Invalid("duplicate operation discriminator"));}
            object.insert("operation".into(),e.operation.into());
            let command:super::host::Command=serde_json::from_value(input).map_err(|_|Invalid("invalid service command"))?;
            let config:ClientConfig=serde_json::from_value(e.config).map_err(|_|Invalid("invalid service config"))?;config.validate()?;
            let request=super::host::Request{protocol:super::host::HostProtocol::MrcHost,version:super::host::VERSION,
                request_id:e.trace_id,trace_id:e.trace_id,command};request.validate()?;
            return Ok(Self{trace_id:e.trace_id,request_id:e.request_id,operation:Operation::Service(request.command,config),
                output_targets:e.output_targets,result_delivery:e.result_delivery});
        }
        let operation = if e.operation == "describe_tools" {
            if client { return Err(Invalid("Host client is not a model tool")); }
            serde_json::from_value::<Empty>(e.input).map_err(|_| Invalid("invalid discovery"))?;
            serde_json::from_value::<Empty>(e.config).map_err(|_| Invalid("invalid discovery"))?;
            Operation::Describe
        } else {
            let binding = if client {
                Binding::Client(serde_json::from_value(e.config).map_err(|_| Invalid("invalid Host binding"))?)
            } else {
                let c: ToolConfig = serde_json::from_value(e.config).map_err(|_| Invalid("invalid Gate binding"))?;
                c.runtime_gate.validate()?;
                Binding::Tool(c)
            };
            binding.host().validate()?;
            match e.operation.as_str() {
                "host_session_open"=>{let input:Empty=serde_json::from_value(e.input).map_err(|_|Invalid("invalid session input"))?;Operation::OpenSession(input,binding)},
                "host_session_close"=>{let input:UnitsInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid session selector"))?;super::state::identifier(&input.session_id)?;Operation::CloseSession(input,binding)},
                "host_session_execution"=>{let input:UnitsInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid session selector"))?;super::state::identifier(&input.session_id)?;Operation::Execution(input,binding)},
                "host_units"=>{let input:UnitsInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid units selector"))?;super::state::identifier(&input.session_id)?;Operation::Units(input,binding)},
                "host_resolve_interruption"=>{let input:ResolveInput=serde_json::from_value(e.input).map_err(|_|Invalid("invalid interruption selector"))?;super::state::identifier(&input.session_id)?;Operation::Resolve(input,binding)},
                "activity_steer" => {
                    let input: SteeringInput = serde_json::from_value(e.input).map_err(|_| Invalid("invalid steering input"))?;
                    super::run::RuntimeControl::Steering { text: input.text.clone() }.validate()?;
                    Operation::Steer(input, binding)
                }
                "set_reasoning_effort" => {
                    if e.request_id.is_none() { return Err(Invalid("reasoning control requires a tool-call request_id")); }
                    let input: ReasoningInput = serde_json::from_value(e.input).map_err(|_| Invalid("invalid reasoning effort"))?;
                    Operation::SetReasoning(input, binding)
                }
                "activity_list" => {
                    let input: ListInput = serde_json::from_value(e.input).map_err(|_| Invalid("invalid activity list"))?;
                    if !(1..=super::host::MAX_ACTIVITY_PAGE).contains(&input.limit) { return Err(Invalid("invalid page limit")); }
                    if let Some(goal) = &input.session_id { super::state::identifier(goal)?; }
                    Operation::List(input, binding)
                }
                "activity_inspect" | "activity_cancel" | "activity_controls" => {
                    let input: ActivityInput = serde_json::from_value(e.input).map_err(|_| Invalid("invalid activity selector"))?;
                    if input.invocation_id.or(binding.host().current_activity_id).is_none() { return Err(Invalid("explicit activity reference required")); }
                    match e.operation.as_str() {
                        "activity_inspect" => Operation::Inspect(input, binding),
                        "activity_controls" => Operation::Controls(input, binding),
                        _ => Operation::Cancel(input, binding),
                    }
                }
                _ => return Err(Invalid("unknown activity operation")),
            }
        };
        Ok(Self { trace_id: e.trace_id, request_id: e.request_id, operation, output_targets: e.output_targets, result_delivery: e.result_delivery })
    }
}

/// Only relevant Host replies, not an unrestricted Host command interface.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ActivityResult {
    SessionOpened { session_id:String },
    SessionClosed { session_id:String },
    SessionExecution { session_id:String, unit_id:Option<TraceId>, interactions:Vec<super::host::ActivityInfo>, control_target:Option<TraceId> },
    Units {session_id:String,active:Option<TraceId>,waiting:Vec<TraceId>,interruption:Option<TraceId>,previous_executions:Vec<TraceId>},
    Activities { activities: Vec<super::host::ActivityInfo>, next_after: Option<TraceId> },
    /// Frozen targets selected at admission; no claim of present availability.
    Activity { activity: super::host::ActivityInfo, output_targets: Vec<crate::output::Target> },
    Controls { invocation_id: TraceId, component: String,#[serde(default,skip_serializing_if="Option::is_none")] position:Option<serde_json::Value>, closed: bool, pending: Vec<super::mailbox::Message>, acknowledged: Vec<TraceId> },
    SteeringRequested { invocation_id: TraceId, submission_id: TraceId },
    CancelRequested { invocation_id: TraceId, requested: bool },
    /// Host accepted the update; Run applies it before the next model invocation.
    ReasoningRequested { invocation_id: TraceId, submission_id: TraceId, effort: super::turn::Effort },
}
impl Validate for ActivityResult {
    fn validate(&self) -> Result<(), Invalid> {
        match self {
            Self::SessionOpened{session_id}|Self::SessionClosed{session_id}=>super::state::identifier(session_id),
            Self::SessionExecution{session_id,unit_id,interactions,control_target}=>super::host::validate_execution(session_id,unit_id,interactions,control_target),
            Self::Units{session_id,waiting,previous_executions,..}=>{super::state::identifier(session_id)?;if waiting.len()>1024||previous_executions.len()>2048{return Err(Invalid("unit status bound"));}Ok(())},
            Self::Activity { activity, output_targets } => {
                activity.validate()?;
                crate::output::validate_targets(output_targets)
            },
            Self::Activities { activities, next_after } => {
                if activities.len() > super::host::MAX_ACTIVITY_PAGE || next_after.is_some() && activities.last().map(|a| a.invocation_id) != *next_after { return Err(Invalid("invalid activity page")); }
                for activity in activities { activity.validate()?; }
                Ok(())
            }
            Self::Controls { component, pending, acknowledged, position,.. } => {if let Some(value)=position{super::mailbox::validate_position(value)?;}super::mailbox::validate_snapshot(component,pending,acknowledged)},
            Self::SteeringRequested { .. } | Self::CancelRequested { .. } | Self::ReasoningRequested { .. } => Ok(()),
        }
    }
}

pub fn request_schema(client: bool) -> Value {
    let mut schema=json!({"oneOf": Operation::schema_definitions(client).into_iter().map(|(op, mut input, config, description)| {
        input["description"]=json!(description);
        let mut s = crate::schemas::request();
        s["properties"]["operation"] = json!({"const":op});
        s["properties"]["input"] = input;
        s["properties"]["config"] = config;
        if op == "set_reasoning_effort" {
            s["required"].as_array_mut().expect("request required fields").push(json!("request_id"));
        }
        s
    }).collect::<Vec<_>>()});
    if client{schema["oneOf"].as_array_mut().unwrap().extend(super::host::command_requests::<ClientConfig>()["oneOf"].as_array().unwrap().clone());}
    schema
}
pub fn response_schema() -> Value {
    let mut s = crate::schemas::product();
    s["x-mrc-operation-rejection"] = crate::schemas::generated::<RejectedResult>();
    s["x-mrc-operation-results"] = json!({"host_session_open":crate::schemas::generated::<ActivityResult>(),"host_session_close":crate::schemas::generated::<ActivityResult>(),"host_session_execution":crate::schemas::generated::<ActivityResult>(),"host_units":crate::schemas::generated::<ActivityResult>(),"host_resolve_interruption":crate::schemas::generated::<ActivityResult>(),"activity_controls":crate::schemas::generated::<ActivityResult>(), "activity_steer":crate::schemas::generated::<ActivityResult>(), "activity_list":crate::schemas::generated::<ActivityResult>(), "activity_inspect":crate::schemas::generated::<ActivityResult>(), "activity_cancel":crate::schemas::generated::<ActivityResult>(), "set_reasoning_effort":crate::schemas::generated::<ActivityResult>()});
    for variant in super::host::command_requests::<ClientConfig>()["oneOf"].as_array().unwrap(){
        let name=variant["properties"]["operation"]["const"].as_str().unwrap();
        s["x-mrc-operation-results"][name]=crate::schemas::generated::<super::host::Reply>();
    }
    s
}

/// A rejected operation in a valid common envelope has a correlated, incomplete product.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RejectedResult {
    pub result_complete: bool,
    pub error: crate::tools::OperationError,
}

#[cfg(test)]
mod reasoning_tests {
    use super::*;
    #[test]
    fn reasoning_is_a_typed_current_run_operation() {
        let raw = json!({"protocol":"mrc-component","version":1,
            "trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"call-1",
            "operation":"set_reasoning_effort","input":{"effort":"xhigh"},
            "config":{"host_socket_path":"/host.sock"}});
        assert!(matches!(Request::parse(raw.clone(), true).unwrap().operation, Operation::SetReasoning(..)));
        for input in [json!({}), json!({"effort":"unknown"}), json!({"effort":4}),
            json!({"effort":"high","invocation_id":"12345678-1234-4234-8234-123456789abc"})] {
            let mut bad = raw.clone();
            bad["input"] = input;
            assert!(Request::parse(bad, true).is_err());
        }
        let mut missing_id = raw;
        missing_id.as_object_mut().unwrap().remove("request_id");
        assert!(Request::parse(missing_id, true).is_err());
        let schema = request_schema(true);
        let reasoning = schema["oneOf"].as_array().unwrap().iter()
            .find(|s| s["properties"]["operation"]["const"] == "set_reasoning_effort").unwrap();
        assert!(reasoning["required"].as_array().unwrap().contains(&json!("request_id")));
    }
}

#[cfg(test)]
mod steering_tests {
    use super::*;
    #[test]
    fn steering_requires_explicit_ids_and_valid_text_in_both_entry_modes() {
        let input = json!({"invocation_id":"12345678-1234-4234-8234-123456789abc",
            "submission_id":"22345678-1234-4234-8234-123456789abc","text":"Inspect the failing test first. 日本語"});
        for client in [true, false] {
            let config = if client { json!({"host_socket_path":"/host.sock"}) } else {
                json!({"host":{"host_socket_path":"/host.sock"},
                    "runtime_gate":{"socket_path":"/gate.sock","adapter_binary":"/bin/gate"}})
            };
            let raw = json!({"protocol":"mrc-component","version":1,
                "trace_id":"32345678-1234-4234-8234-123456789abc",
                "operation":"activity_steer","input":input,"config":config});
            assert!(matches!(Request::parse(raw.clone(), client).unwrap().operation, Operation::Steer(..)));
            for field in ["invocation_id", "submission_id", "text"] {
                let mut bad = raw.clone(); bad["input"].as_object_mut().unwrap().remove(field);
                assert!(Request::parse(bad, client).is_err());
            }
            for text in ["".to_string(), " ".to_string(), "x".repeat(super::super::host::MAX_PROMPT + 1)] {
                let mut bad = raw.clone(); bad["input"]["text"] = json!(text);
                assert!(Request::parse(bad, client).is_err());
            }
            let mut bad = raw; bad["input"]["host_socket_path"] = json!("/other.sock");
            assert!(Request::parse(bad, client).is_err());
        }
        assert!(Operation::schema_definitions(false).iter().any(|(name,_,_,_)| *name == "activity_steer"));
        assert!(response_schema()["x-mrc-operation-results"]["activity_steer"].is_object());
    }
}

#[cfg(test)]
mod controls_tests {
    use super::*;
    #[test]
    fn controls_require_explicit_or_trusted_target_and_reject_mutation_arguments() {
        for client in [true, false] {
            let host = json!({"host_socket_path":"/host.sock"});
            let config = if client { host.clone() } else { json!({"host":host,
                "runtime_gate":{"socket_path":"/gate.sock","adapter_binary":"/bin/gate"}}) };
            let mut raw = json!({"protocol":"mrc-component","version":1,
                "trace_id":"12345678-1234-4234-8234-123456789abc",
                "operation":"activity_controls","input":{},"config":config});
            assert!(Request::parse(raw.clone(), client).is_err());
            raw["input"] = json!({"invocation_id":"22345678-1234-4234-8234-123456789abc"});
            assert!(matches!(Request::parse(raw.clone(), client).unwrap().operation, Operation::Controls(..)));
            for field in ["finish_if_empty", "submission_ids", "host_socket_path"] {
                let mut bad = raw.clone(); bad["input"][field] = json!(true);
                assert!(Request::parse(bad, client).is_err());
            }
            raw["input"] = json!({});
            let config = if client { &mut raw["config"] } else { &mut raw["config"]["host"] };
            config["current_activity_id"] = json!("22345678-1234-4234-8234-123456789abc");
            assert!(Request::parse(raw, client).is_ok());
        }
        assert!(response_schema()["x-mrc-operation-results"]["activity_controls"].is_object());
    }
}
