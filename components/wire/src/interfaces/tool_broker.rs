//! Read-only endpoint tools and bounded Broker service client.
use crate::TraceId;
use crate::validation::{Invalid, Validate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const TOOL_COMPONENT: &str = "mrc-tool-broker";
pub const CLIENT_COMPONENT: &str = "mrc-broker-client";
pub const MAX_REQUEST: usize = 1_048_576;
pub const MAX_RESPONSE: usize = 16_777_216;
pub const CLEANUP_SECONDS: u64 = 2;
pub const DELIVERY_SECONDS: u64 = 5;

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EndpointInput {
    pub target_id: String,
}
/// Read a retained byte range from an explicitly identified existing collection.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionReadInput {
    pub target_id: String,
    pub collection_id: TraceId,
    pub offset: u64,
    #[schemars(range(min = 1, max = 65536))]
    pub max_bytes: u32,
    #[schemars(range(min = 0, max = 30000))]
    pub wait_ms: u32,
}
impl Validate for CollectionReadInput {
    fn validate(&self) -> Result<(), Invalid> {
        crate::output::identifier(&self.target_id)?;
        if self.max_bytes == 0 || self.max_bytes > 65536 || self.wait_ms > 30000 {
            return Err(Invalid("invalid collection read bounds"));
        }
        Ok(())
    }
}
/// Explicit observation bounds, also used as trusted deployment ceilings.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadLimits {
    #[schemars(range(min = 1, max = 300))]
    pub duration_seconds: u64,
    #[schemars(range(min = 1, max = 1024))]
    pub max_records: usize,
    #[schemars(range(min = 1, max = 1048576))]
    pub max_bytes: usize,
}
impl Default for ReadLimits {
    fn default() -> Self {
        Self {
            duration_seconds: 30,
            max_records: 128,
            max_bytes: 1_048_576,
        }
    }
}
impl Validate for ReadLimits {
    fn validate(&self) -> Result<(), Invalid> {
        if !(1..=300).contains(&self.duration_seconds)
            || !(1..=1024).contains(&self.max_records)
            || !(1..=1_048_576).contains(&self.max_bytes)
        {
            return Err(Invalid("invalid live-read bounds"));
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadInput {
    pub target_id: String,
    pub limits: ReadLimits,
}
impl ReadInput {
    pub fn validate_for(&self, config: &ClientConfig) -> Result<(), Invalid> {
        crate::output::identifier(&self.target_id)?;
        self.limits.validate()?;
        let ceiling = &config.read_limits;
        if self.limits.duration_seconds > ceiling.duration_seconds
            || self.limits.max_records > ceiling.max_records
            || self.limits.max_bytes > ceiling.max_bytes
        {
            return Err(Invalid("live-read bounds exceed configured ceilings"));
        }
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReadEnd {
    Deadline,
    RecordLimit,
    ByteLimit,
    Disconnected,
    MalformedRecord,
    TransportError,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LiveRead {
    pub target_id: String,
    pub records: Vec<crate::output::Record>,
    /// Stream bytes consumed, including LF and any discarded partial/invalid frame.
    pub bytes_read: usize,
    pub end_reason: ReadEnd,
}
impl Validate for LiveRead {
    fn validate(&self) -> Result<(), Invalid> {
        crate::output::identifier(&self.target_id)?;
        if self.records.len() > 1024
            || self.bytes_read > 1_048_576
            || self.bytes_read < self.records.len()
        {
            return Err(Invalid("invalid live-read result bounds"));
        }
        for record in &self.records {
            record.validate()?;
            if record.target_id != self.target_id {
                return Err(Invalid("live-read target mismatch"));
            }
        }
        Ok(())
    }
}
impl LiveRead {
    pub fn validate_for(&self, input: &ReadInput) -> Result<(), Invalid> {
        self.validate()?;
        if self.target_id != input.target_id
            || self.records.len() > input.limits.max_records
            || self.bytes_read > input.limits.max_bytes
            || (self.end_reason == ReadEnd::RecordLimit
                && self.records.len() != input.limits.max_records)
            || (self.end_reason == ReadEnd::ByteLimit && self.bytes_read != input.limits.max_bytes)
        {
            return Err(Invalid("live-read result does not match request"));
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    /// Trusted path on the Gate/client machine, never a tool argument.
    pub broker_socket_path: String,
    #[serde(default = "timeout")]
    #[schemars(range(min = 1, max = 300))]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub read_limits: ReadLimits,
}
fn timeout() -> u64 {
    10
}
impl Validate for ClientConfig {
    fn validate(&self) -> Result<(), Invalid> {
        super::runtime_gate::socket(std::path::Path::new(&self.broker_socket_path))?;
        if !(1..=300).contains(&self.timeout_seconds) {
            return Err(Invalid("invalid Broker timeout"));
        }
        self.read_limits.validate()
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolConfig {
    pub runtime_gate: super::runtime_gate::Binding,
    pub broker: ClientConfig,
}
pub enum Binding {
    Tool(ToolConfig),
    Client(ClientConfig),
}
impl Binding {
    pub fn broker(&self) -> &ClientConfig {
        match self {
            Self::Tool(c) => &c.broker,
            Self::Client(c) => c,
        }
    }
}
pub enum Operation {
    Describe,
    List(Binding),
    Inspect(EndpointInput, Binding),
    Read(ReadInput, Binding),
    ReadCollection(CollectionReadInput, Binding),
}
impl Operation {
    pub fn schema_definitions(client: bool) -> Vec<(&'static str, Value, Value, &'static str)> {
        let config = if client {
            crate::schemas::generated::<ClientConfig>()
        } else {
            crate::schemas::generated::<ToolConfig>()
        };
        vec![
            ("describe_tools", crate::schemas::generated::<Empty>(), crate::schemas::generated::<Empty>(), "Describe endpoint tools without contacting services."),
            ("endpoint_list", crate::schemas::generated::<Empty>(), config.clone(), "List Broker endpoint IDs, subject to the service reply byte bound. This is not an inventory of every runtime socket."),
            ("endpoint_inspect", crate::schemas::generated::<EndpointInput>(), config.clone(), "Inspect Broker receiver readiness, consumer attachment availability, selection/scope intent and SSH process facts. Scope is applicability, not exclusive goal ownership; advertisement is not proof of live Host registration. Does not attach or create receivers."),
            ("endpoint_read", crate::schemas::generated::<ReadInput>(), config.clone(), "Observe subsequent output from an existing Broker consumer attachment with explicit duration, record and byte bounds. No replay, receiver creation or inferred goal ownership. Returns complete records and an explicit stop reason; disconnect may include lag and does not prove activity settlement."),
            ("endpoint_read_collection", crate::schemas::generated::<CollectionReadInput>(), config, "Read bounded retained Output bytes from an existing Broker endpoint collection. Use endpoint_inspect for its collection ID and pass next_offset for continuation. Returns base64 byte chunks and retention/loss facts; chunks may split records or UTF-8. Does not enable collection, attach a consumer, consume data or infer execution settlement. Empty reads are not completion; Broker restart loses collections."),
        ].into_iter().filter(|(name, _, _, _)| !client || *name != "describe_tools").collect()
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
            serde_json::from_value(raw).map_err(|_| Invalid("invalid endpoint envelope"))?;
        e.validate()?;
        let operation = if e.operation == "describe_tools" {
            if client {
                return Err(Invalid("Broker client is not a model tool"));
            }
            serde_json::from_value::<Empty>(e.input).map_err(|_| Invalid("invalid discovery"))?;
            serde_json::from_value::<Empty>(e.config).map_err(|_| Invalid("invalid discovery"))?;
            Operation::Describe
        } else {
            let binding = if client {
                Binding::Client(
                    serde_json::from_value(e.config)
                        .map_err(|_| Invalid("invalid Broker binding"))?,
                )
            } else {
                let c: ToolConfig = serde_json::from_value(e.config)
                    .map_err(|_| Invalid("invalid Gate binding"))?;
                c.runtime_gate.validate()?;
                Binding::Tool(c)
            };
            binding.broker().validate()?;
            match e.operation.as_str() {
                "endpoint_list" => {
                    serde_json::from_value::<Empty>(e.input)
                        .map_err(|_| Invalid("invalid endpoint list"))?;
                    Operation::List(binding)
                }
                "endpoint_inspect" => {
                    let input: EndpointInput = serde_json::from_value(e.input)
                        .map_err(|_| Invalid("invalid endpoint selector"))?;
                    crate::output::identifier(&input.target_id)?;
                    Operation::Inspect(input, binding)
                }
                "endpoint_read" => {
                    let input: ReadInput = serde_json::from_value(e.input)
                        .map_err(|_| Invalid("invalid live-read input"))?;
                    input.validate_for(binding.broker())?;
                    Operation::Read(input, binding)
                }
                "endpoint_read_collection" => {
                    let input: CollectionReadInput = serde_json::from_value(e.input)
                        .map_err(|_| Invalid("invalid collection-read input"))?;
                    input.validate()?;
                    Operation::ReadCollection(input, binding)
                }
                _ => return Err(Invalid("unknown endpoint operation")),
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
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EndpointResult {
    CollectionRead {
        target_id: String,
        collection: super::broker::CollectionInfo,
        offset: u64,
        next_offset: u64,
        data_base64: String,
    },
    Read {
        read: LiveRead,
    },
    Targets {
        target_ids: Vec<String>,
    },
    Endpoint {
        endpoint: super::broker::EndpointInfo,
    },
}
impl Validate for EndpointResult {
    fn validate(&self) -> Result<(), Invalid> {
        match self {
            Self::CollectionRead { target_id, collection, offset, next_offset, data_base64 } =>
                super::broker::validate_collection_read(target_id, collection, *offset, *next_offset, data_base64),
            Self::Endpoint { endpoint } => endpoint.validate(),
            Self::Read { read } => read.validate(),
            Self::Targets { target_ids } => {
                let mut ids = std::collections::BTreeSet::new();
                for id in target_ids {
                    crate::output::identifier(id)?;
                    if !ids.insert(id) {
                        return Err(Invalid("duplicate endpoint"));
                    }
                }
                Ok(())
            }
        }
    }
}
pub fn request_schema(client: bool) -> Value {
    json!({"oneOf": Operation::schema_definitions(client).into_iter().map(|(op, mut input, config, description)| {
        input["description"]=json!(description);
        let mut s = crate::schemas::request();
        s["properties"]["operation"] = json!({"const":op});
        s["properties"]["input"] = input;
        s["properties"]["config"] = config;
        s
    }).collect::<Vec<_>>()})
}
pub fn response_schema() -> Value {
    let mut s = crate::schemas::product();
    s["x-mrc-operation-results"] = json!({"endpoint_list":crate::schemas::generated::<EndpointResult>(), "endpoint_inspect":crate::schemas::generated::<EndpointResult>(), "endpoint_read":crate::schemas::generated::<EndpointResult>(), "endpoint_read_collection":crate::schemas::generated::<EndpointResult>()});
    s
}
