//! Operation descriptions projected from an owner's existing public schema.
//! There is no separate UI exposure allowlist. The ordinary request and response
//! contracts remain authoritative; this is only a projection.
//! Discovery keeps independent contracts and supported live interfaces separate.
//! A supported live interface does not establish an available instance.
pub mod text;
use crate::{Contract, validation::Invalid};
use serde_json::Value;

/// Project operations from an internally tagged owner enum.
/// The enum and its field schemas remain the authority, not the adapter.
pub fn project_requests<T: schemars::JsonSchema, C: schemars::JsonSchema>() -> Value {
    let source = crate::schemas::generated::<T>();
    let mut requests = Vec::new();
    for mut input in source["oneOf"].as_array().expect("tagged owner commands").clone() {
        // Flattened delegated enums have their own owner projection.
        if input["properties"]["operation"]["const"].as_str().is_none() {continue;}
        let operation = input["properties"].as_object_mut().unwrap().remove("operation").unwrap();
        input["required"].as_array_mut().unwrap().retain(|v| v != "operation");
        let mut request = crate::schemas::generated::<crate::component::Request<Value, C>>();
        request["properties"]["operation"] = operation;
        request["properties"]["input"] = input;
        requests.push(request);
    }
    let mut schema=serde_json::json!({"oneOf": requests});
    if let Some(definitions)=source.get("$defs"){schema["$defs"]=definitions.clone();}
    schema
}

#[derive(Debug)]
pub struct Command<'a> {
    pub operation: &'a str,
    pub help: &'a str,
    root: &'a Value,
    variant: &'a Value,
    input: &'a Value,
    discriminator: &'a str,
}

impl Command<'_> {
    pub fn live_outcome(&self) -> Result<&str, Invalid> {
        self.variant.get("x-mrc-outcome").and_then(Value::as_str)
            .filter(|s| matches!(*s, "receipt_only" | "owner_reply"))
            .ok_or(Invalid("live operation requires explicit outcome promise"))
    }
    /// Materialize only when needed, not once per command during discovery
    /// validation. Retain root definitions and narrow to this operation.
    pub fn request_schema(&self) -> Value {
        let mut request=self.root.clone();
        if request.get("oneOf").is_some() {
            request["oneOf"]=Value::Array(vec![self.variant.clone()]);
        }
        request
    }
}

impl Contract {
    pub fn commands(&self) -> Result<Vec<Command<'_>>, Invalid> {
        declared(&self.request, "operation", true)
    }

    pub fn capabilities(&self) -> Result<Vec<Capability<'_>>, Invalid> {
        let commands = self.commands()?;
        if commands.is_empty() { return Ok(vec![]); }
        let owner = self.owner.as_deref().ok_or(Invalid("operation contract requires owner"))?;
        if !identifier(owner) { return Err(Invalid("invalid command owner")); }
        Ok(commands.into_iter().map(|command| Capability {
            owner, interface: &self.id, version: u32::from(self.version), command,
            access: Access::Bin, target: Target::ConfiguredEndpoint,
            max_input_bytes: self.max_input_bytes,
            outcome: Outcome::Process { response: self.response.as_ref(), execution: self.execution.as_ref(), max_output_bytes: self.max_output_bytes },
        }).collect())
    }
}

/// A borrowed projection, never a second authority for operation schemas.
pub struct Capability<'a> {
    pub owner: &'a str,
    pub interface: &'a str,
    pub version: u32,
    pub command: Command<'a>,
    pub access: Access,
    pub target: Target,
    /// Full independent request or live command payload, as bounded by its contract.
    pub max_input_bytes: u64,
    pub outcome: Outcome<'a>,
}

impl Capability<'_> {
    pub fn summary(&self)->String {
        let access=match self.access{Access::Bin=>"bin",Access::Live=>"live"};
        let target=match self.target{Target::ConfiguredEndpoint=>"configured endpoint",Target::ExactInstance=>"exact live instance"};
        let outcome=match self.outcome{Outcome::ReceiptOnly=>"delivery receipt; consumption and application remain unobserved",Outcome::OwnerReply{..}=>"correlated owner reply",Outcome::Process{..}=>"bounded process product; domain outcome remains owner-defined"};
        format!("Owner: {}; access: {access}; target: {target}; outcome: {outcome}.",self.owner)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access { Bin, Live }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target { ConfiguredEndpoint, ExactInstance }

pub enum Outcome<'a> {
    Process { response: Option<&'a Value>, execution: Option<&'a crate::execution::ExecutionContract>, max_output_bytes: Option<u64> },
    ReceiptOnly,
    OwnerReply { response: &'a Value, max_output_bytes: usize },
}

pub fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl crate::interfaces::mailbox::LiveDescription {
    pub fn capabilities(&self) -> Result<Vec<Capability<'_>>, Invalid> {
        use crate::validation::Validate;
        self.validate()?;
        self.commands()?.into_iter().map(|command| {
            let outcome = match self.response_bound(command.operation)? {
                None => Outcome::ReceiptOnly,
                Some(max_output_bytes) => Outcome::OwnerReply { response: self.response.as_ref().expect("response contract"), max_output_bytes },
            };
            Ok(Capability {
            owner: &self.component, interface: &self.interface, version: self.version, command,
            access: Access::Live, target: Target::ExactInstance,
            max_input_bytes: crate::interfaces::mailbox::MAX_BYTES as u64, outcome,
        })}).collect()
    }
}

pub fn declared<'a>(root: &'a Value, discriminator: &'a str, envelope: bool) -> Result<Vec<Command<'a>>, Invalid> {
    let variants: Vec<&Value> = match root.get("oneOf") {
        Some(Value::Array(variants)) => variants.iter().collect(),
        Some(_) => return Err(Invalid("invalid command request variants")),
        None => vec![root],
    };
    let mut commands = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for variant in variants {
        if envelope {
            // Describe the existing common envelope, not a conversion of other
            // native protocols that also happen to spell operation.
            let protocol=&variant["properties"]["protocol"];
            if protocol["const"]!="mrc-component" && protocol["enum"]!=serde_json::json!(["mrc-component"]){continue;}
        }
        let input = if envelope { &variant["properties"]["input"] } else { variant };
        let Some(operation)=variant["properties"][discriminator]["const"].as_str() else{continue;};
        if operation.is_empty()||operation.contains('\0'){return Err(Invalid("invalid operation name"));}
        if !seen.insert(operation) {
            return Err(Invalid("duplicate operation"));
        }
        commands.push(Command {
            operation,
            help: input.get("description").and_then(Value::as_str).unwrap_or(""),
            root,
            variant, input, discriminator,
        });
        commands.last().unwrap().text_mapping()?;
    }
    Ok(commands)
}
