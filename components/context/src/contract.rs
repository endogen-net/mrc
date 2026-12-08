//! Normalize the shared validated Context request into local assembly inputs.
use serde_json::{Value, json};
use crate::domain::{Build, BuildLimits, PinnedPolicy, ReplayFormat, ScopeId, Source};
use mrc_discovery_protocol::{Component, Contract, Discovery};

pub const MAX_INPUT: usize = 16 * 1024 * 1024;
pub const MAX_OUTPUT: usize = 16 * 1024 * 1024;

pub use mrc_discovery_protocol::interfaces::context::{request_schema,response_schema,conforms};
fn execution() -> mrc_discovery_protocol::execution::ExecutionContract {
    serde_json::from_value(json!({"requests_per_process":1,
        "exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
        "messages":mrc_discovery_protocol::execution::ReportStream::new(),
        "observations":{"schema":mrc_discovery_protocol::schemas::component_observations("context", json!({"type":"object"})),
            "max_record_bytes":65536,"max_records":2,"max_total_bytes":131074},
        "budgets":{"lifecycle":{"cancellation":"SIGINT/SIGTERM stop further work and settle owned source children; unconfirmed cleanup is failed/uncertain", "partial_products":"No partial prepared input; failure stdout is empty", "delivery_failure":"Broken required output or record delivery exits 3; optional sockets do not affect work"},"required_delivery_ms":5000,"cleanup_ms":3000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584+65536}
    })).expect("execution metadata")
}

pub fn discovery() -> Discovery {
    let request = request_schema();
    let configuration = request["properties"]["config"].clone();
    Discovery {
        live_interfaces: vec![],
        discovery_version: 2,
        component: Component { role: Some(mrc_discovery_protocol::ComponentRole::Context), id:"context".into(), executable:"mrc-context".into(),
            version:env!("CARGO_PKG_VERSION").into(),
            description:"Read-only bounded context from captured source history".into() },
        contracts: vec![Contract { owner: Some("context".into()), id:"mrc-component".into(), version:1,
            invocation:vec!["invoke".into()], transport:"json-line".into(),
            max_input_bytes:MAX_INPUT as u64, max_output_bytes:Some(MAX_OUTPUT as u64),
            response:Some(response_schema()), request, configuration,
            execution: Some(execution()), configuration_location:"request.config".into() }],
    }
}

pub fn request_id(value: &Value) -> Option<String> {
    let id = value.get("request_id")?;
    conforms(id, &request_schema()["properties"]["request_id"]).then(|| id.as_str().unwrap().to_owned())
}

pub struct Admission {
    pub trace_id: mrc_discovery_protocol::correlation::TraceId,
    pub build: Build,
    pub output_targets:Vec<mrc_discovery_protocol::output::Target>,
    pub result_delivery:mrc_discovery_protocol::output::ResultDelivery,
}

pub fn normalize(value: &Value) -> Result<Admission, Outcome> {
    use mrc_discovery_protocol::interfaces::context as wire;
    let request=wire::parse(value.clone()).map_err(|_|Outcome::failed("input_invalid","Invalid Context request"))?.into_inner();
    let source = |source: wire::Source| Source {
        ssh: source.endpoint.ssh, command: source.endpoint.command.into_os_string().into_string().expect("validated UTF-8 command"), args: source.endpoint.args,
        database: source.config.database_path.into(),
    };
    let config = request.config;
    if !request.input.policies.is_empty() && config.policy.is_none() {
        return Err(Outcome::failed("input_invalid", "Pinned policies require a Policy source"));
    }
    Ok(Admission {
        trace_id: request.trace_id,
        output_targets:request.output_targets,result_delivery:request.result_delivery,
        build: Build {
            window: request.input.window,
            scope: ScopeId(request.input.scope_id), prompt: request.input.prompt,
            additional_instructions: request.input.additional_instructions, paths: request.input.paths, instructions: request.input.instructions,
            policies: request.input.policies.into_iter().map(|p| PinnedPolicy {
                document: p.document_id, revision: p.revision,
            }).collect(),
            state: source(config.state), understanding: config.understanding.map(source), policy: config.policy.map(source),
            replay: if config.history_projection == "conversation_v1" { ReplayFormat::ConversationV1 } else { ReplayFormat::OpenAiResponsesV1 },
            limits: BuildLimits { budget_bytes: config.budget_bytes, max_source_bytes: config.max_source_bytes,
                history_page_size: config.history_page_size, max_history_interactions: config.max_history_interactions,
                source_timeout_seconds: config.source_timeout_seconds, build_timeout_seconds: config.build_timeout_seconds },
        }
    })
}

#[derive(Clone, Copy)]
pub enum Status { Completed, Failed, Cancelled, Limit }
pub struct Outcome {
    pub status: Status,
    pub code: &'static str,
    pub message: &'static str,
    pub result: Option<Value>,
    pub stats: Option<Value>,
    pub uncertain: bool,
    pub facts: serde_json::Map<String,Value>,
    pub causes: Vec<String>,
    pub dependencies: Vec<mrc_discovery_protocol::report::ObservationRef>,
}
impl Outcome {
    pub fn completed(result: Value) -> Self {
        Self { status:Status::Completed, code:"completed", message:"", result:Some(result), stats:None, uncertain:false, facts:Default::default(), causes:Vec::new(), dependencies:Vec::new() }
    }
    pub fn failed(code: &'static str, message: &'static str) -> Self {
        Self { status:Status::Failed, code, message, result:None, stats:None, uncertain:false, facts:Default::default(), causes:Vec::new(), dependencies:Vec::new() }
    }
    pub fn limit(code: &'static str, message: &'static str) -> Self {
        Self { status:Status::Limit, code, message, result:None, stats:None, uncertain:false, facts:Default::default(), causes:Vec::new(), dependencies:Vec::new() }
    }
    pub fn uncertain(code: &'static str, message: &'static str) -> Self {
        Self { uncertain:true, ..Self::failed(code, message) }
    }
    pub fn cancelled() -> Self {
        Self { status:Status::Cancelled, code:"cancelled", message:"Request stopped", result:None, stats:None, uncertain:false, facts:Default::default(), causes:Vec::new(), dependencies:Vec::new() }
    }
    pub fn response_limit() -> Self {
        Self::limit("response_limit", "Response exceeds the declared byte bound")
    }
    pub fn status_name(&self) -> &'static str {
        match self.status { Status::Completed => "completed", Status::Failed => "failed", Status::Cancelled => "cancelled", Status::Limit => "limit" }
    }
    pub fn rejected(&self) -> bool {
        matches!(self.code, "input_invalid" | "observation_invalid" | "error_socket_invalid" | "invalid_cli" | "input_framing_failed")
    }
    pub fn native(mut self, error:std::io::Error)->Self {self.facts.extend(mrc_reporting::io_facts(&error));self}
    pub fn dependency(mut self, reference:mrc_discovery_protocol::report::ObservationRef)->Self {self.dependencies.push(reference);self}
    pub fn record(&self,id:Option<&str>,trace_id:Option<mrc_discovery_protocol::TraceId>,timestamp_ms:i64)->mrc_discovery_protocol::report::Report {
        use mrc_discovery_protocol::{message::{ErrorOutcome,Settlement},report::{Level,Disposition}};
        let outcome=if self.code=="output_delivery_failed"{ErrorOutcome::DeliveryFailed}else if self.rejected(){ErrorOutcome::Rejected}else{match self.status {
            Status::Failed=>ErrorOutcome::Failed,Status::Cancelled=>ErrorOutcome::Cancelled,Status::Limit=>ErrorOutcome::Limit,Status::Completed=>panic!("completed work is not an error")
        }};
        let context=mrc_reporting::Reporter::new("mrc-context",env!("CARGO_PKG_VERSION")).context(trace_id,id.map(str::to_owned),None);
        let mut record=context.header(Level::Error,Disposition::Terminal,self.code,self.message,self.facts.clone()).expect("wall clock available");
        record.timestamp_ms=timestamp_ms;record.outcome=Some(outcome);record.settlement=self.uncertain.then_some(Settlement::Uncertain);
        record.causes=(!self.causes.is_empty()).then(||self.causes.clone());record.dependencies=(!self.dependencies.is_empty()).then(||self.dependencies.clone());record
    }
    pub fn response(&self, id: Option<&str>, trace_id: mrc_discovery_protocol::correlation::TraceId) -> Value {
        let mut response = json!({"protocol":"mrc-component", "version":1,"trace_id":trace_id,"result":self.result.as_ref().expect("completed product")});
        if let Some(id) = id { response["request_id"] = json!(id); }
        response
    }
}
