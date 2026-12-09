//! Pure checks for common wire formats. No component policy, I/O or payload
//! interpretation. Named interface validation belongs beside those later types.
use serde::Serialize;
use crate::{component::*, message::*, execution::*, Discovery};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid(pub &'static str);
impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.0) }
}
impl std::error::Error for Invalid {}

/// Validate common structural invariants, for both producers and consumers.
/// Raw Serde decoding alone is not a validated boundary; use codec::decode.
pub trait Validate { fn validate(&self) -> Result<(), Invalid>; }
fn require(ok: bool, reason: &'static str) -> Result<(), Invalid> {
    if ok { Ok(()) } else { Err(Invalid(reason)) }
}
fn nonempty(value: &str) -> Result<(), Invalid> { require(!value.is_empty(), "empty wire field") }
fn bounded(value: &str, max: usize) -> Result<(), Invalid> {
    nonempty(value)?;
    require(value.len() <= max, "wire field exceeds byte limit")
}
fn correlation(value: &Option<String>) -> Result<(), Invalid> {
    if let Some(value) = value { bounded(value, MAX_REQUEST_ID_BYTES)?; }
    Ok(())
}
fn object<T: Serialize>(value: &T) -> Result<(), Invalid> {
    require(serde_json::to_value(value).map_err(|_| Invalid("cannot encode wire shape"))?.is_object(), "wire payload must be an object")
}

impl<I: Serialize, C: Serialize> Validate for Request<I, C> {
    fn validate(&self) -> Result<(), Invalid> {
        require(self.version == crate::component::VERSION, "unsupported component version")?;
        nonempty(&self.operation)?;
        correlation(&self.request_id)?;
        if let Some(binding)=&self.mailbox {
            binding.validate()?;
            require(binding.invocation_id==self.trace_id,"mailbox correlation mismatch")?;
        }
        object(&self.input)?; object(&self.config)?;
        crate::output::validate_targets(&self.output_targets)?;
        Ok(())
    }
}
impl Validate for serde_json::Value {
    fn validate(&self) -> Result<(), Invalid> { require(self.is_object(), "wire payload must be an object") }
}
impl<R: Serialize + Validate> Validate for Product<R> {
    fn validate(&self) -> Result<(), Invalid> {
        require(self.version == crate::component::VERSION, "unsupported component version")?;
        correlation(&self.request_id)?;
        object(&self.result)?;
        self.result.validate()
    }
}
impl Validate for ExecutionContract {
    fn validate(&self) -> Result<(), Invalid> {
        require(self.requests_per_process == crate::component::REQUESTS_PER_PROCESS, "only one request per process is supported")?;
        let e = &self.exits;
        require([e.success, e.production_failure, e.input_rejection, e.delivery_failure] == [EXIT_SUCCESS, EXIT_PRODUCTION_FAILURE, EXIT_INPUT_REJECTION, EXIT_DELIVERY_FAILURE], "invalid exit classification")?;
        self.messages.validate()?;
        if let Some(v) = &self.observations { v.validate()?; }
        let b = &self.budgets;
        require([b.required_delivery_ms, b.optional_buffer_bytes].iter().all(|v| *v > 0), "required delivery and buffer budgets must be positive")?;
        if let Some(cleanup_ms) = b.cleanup_ms { require(cleanup_ms > 0, "declared cleanup budget must be positive")?; }
        object(&b.lifecycle)
    }
}
impl Validate for Records {
    fn validate(&self) -> Result<(), Invalid> {
        object(&self.schema)?;
        require(self.max_record_bytes > 0 && self.max_records > 0 && self.max_total_bytes > 0, "record limits must be positive")
    }
}
impl Validate for Discovery {
    fn validate(&self) -> Result<(), Invalid> {
        require(self.discovery_version == crate::DISCOVERY_VERSION, "unsupported discovery version")?;
        let c = &self.component;
        for s in [&c.id, &c.executable, &c.version, &c.description] { nonempty(s)?; }
        let mut interfaces = std::collections::BTreeSet::new();
        let mut operations = std::collections::BTreeSet::new();
        for c in &self.contracts {
            for s in [&c.id, &c.transport, &c.configuration_location] { nonempty(s)?; }
            require(c.version > 0, "invalid contract version")?;
            require(!c.invocation.iter().any(|v| v == "--stream"), "stream invocation is unsupported")?;
            object(&c.request)?; object(&c.configuration)?;
            if let Some(owner) = &c.owner {
                require(crate::commands::identifier(owner), "invalid command owner")?;
            }
            require(interfaces.insert((&c.id, c.version)), "duplicate independent interface")?;
            require(c.request.get("x-mrc-mailbox").is_none(), "live interfaces belong in discovery.live_interfaces")?;
            for capability in c.capabilities()? {
                require(operations.insert((capability.owner, capability.command.operation)), "conflicting independent operation")?;
            }
            if let Some(v) = &c.response { object(v)?; }
            if let Some(v) = c.max_output_bytes { require(v > 0, "output bound must be positive")?; }
            if let Some(e) = &c.execution {
                require(c.invocation == ["invoke"] && c.max_input_bytes > 0 && c.max_output_bytes.is_some() && c.response.is_some(), "incomplete single-request advertisement")?;
                e.validate()?;
            }
        }
        let mut interfaces = std::collections::BTreeSet::new();
        let mut operations = std::collections::BTreeSet::new();
        for description in &self.live_interfaces {
            description.validate()?;
            require(interfaces.insert((&description.interface, description.version)), "duplicate supported live interface")?;
            for capability in description.capabilities()? {
                require(operations.insert((capability.owner, capability.command.operation)), "conflicting supported live operation")?;
            }
        }
        Ok(())
    }
}

impl Validate for ReportStream {
 fn validate(&self)->Result<(),Invalid>{
  object(&self.schema)?;
  require(self.streaming && self.max_frame_bytes==crate::report::FRAME_BYTES && self.max_evidence_chunk_bytes==crate::report::CHUNK_BYTES,"invalid reporting stream bounds")
 }
}

pub fn identifier(value: &str) -> Result<(), Invalid> {
    if value.is_empty() || value.len() > 256 || value.contains('\0') { return Err(Invalid("identifier must be 1..256 UTF-8 bytes without NUL")); }
    Ok(())
}

pub fn valid_tool_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
