//! Owner-described independent invocation. No operation catalogue or retry policy.
use crate::{component, failure::Failure, process::{self, Launch}};
use protocol::{interfaces::invocation::Endpoint, validation::Validate, Contract};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use std::collections::BTreeMap;
const LIMIT: usize = 16 * 1024 * 1024;
const PRODUCT_LIMIT: usize = 64 * 1024 * 1024;
pub struct Commands {
    endpoint: Option<Endpoint>,
    component: String,
    report_component: String,
    contracts: Vec<Contract>,
    operations: BTreeMap<String, Operation>,
}
struct Operation {
    result: jsonschema::Validator,
    max_input: usize,
    max_output: usize,
}
fn invalid(location: &str) -> Failure {
    Failure::new("dependency_error", false).context("location", location)
}
/// Discovery is independent of the transport used by described operations.
/// The caller supplies the selected address and expected owner, never a scan.
pub async fn describe(endpoint: &Endpoint, expected_component: &str) -> Result<protocol::Discovery, Failure> {
    endpoint.validate().map_err(|e| Failure::new("input_invalid", false).native_error(&e))?;
    let endpoint = endpoint.client_endpoint();
    let args = endpoint.discovery_args();
    let cancel = CancellationToken::new();
    let mut bytes = Vec::new();
    let observed = {
        let operation = process::invoke(Launch {
            command: &endpoint.command, args: &args, ssh: endpoint.ssh.as_ref(),
            cwd: None, input: &[], frame_limit: LIMIT, output_limit: LIMIT,
        }, &cancel, |frame, _| { bytes.extend_from_slice(frame); bytes.push(b'\n'); Ok(()) });
        tokio::pin!(operation);
        tokio::select! {
            result = &mut operation => result,
            _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {
                cancel.cancel(); operation.await
            }
        }.map_err(Failure::process)?
    };
    if observed.error.is_some() || !observed.exit.success() {
        return Err(invalid("discovery process").observed(&observed.observed_reports));
    }
    let discovery: protocol::Discovery = protocol::codec::decode_detailed(&bytes, LIMIT).map_err(|error| {
        let context = mrc_reporting::Reporter::new("mrc-cli", env!("CARGO_PKG_VERSION")).context(None, None, None);
        let _ = context.rejected_product(observed.observed_reports.observation_ref.clone(), &error,
            (!matches!(expected_component, "auth" | "mrc-auth")).then_some((bytes.as_slice(), protocol::report::EndedBy::Eof)));
        invalid("discovery").observed(&observed.observed_reports)
    })?;
    if discovery.component.id != expected_component { return Err(invalid("component.id")); }
    Ok(discovery)
}
impl Commands {
    /// Configured addressing is enough to invoke. Discovery supplies help and
    /// result descriptions, not permission to issue an operation.
    pub fn configured(endpoint: Endpoint, component: &str) -> Self {
        Self { endpoint: Some(endpoint.client_endpoint()), component: component.into(),
            report_component: component.into(), contracts: vec![], operations: BTreeMap::new() }
    }
    /// Resolve the standard executable only when called, not at UI startup.
    pub fn standard(executable: &str, component: &str) -> Self {
        Self { endpoint: None, component: component.into(), report_component: executable.into(),
            contracts: vec![], operations: BTreeMap::new() }
    }
    fn endpoint(&self) -> Result<Endpoint, Failure> {
        self.endpoint.clone().map(Ok).unwrap_or_else(|| crate::runtime::endpoint(&self.report_component))
    }
    pub fn owner_description(mut self,owner:&str)->Self{
        self.contracts.retain(|c|c.owner.as_deref().is_none_or(|o|o==owner));
        let names=self.contracts.iter().flat_map(|c|c.commands().unwrap_or_default()).map(|c|c.operation.to_owned()).collect::<std::collections::BTreeSet<_>>();
        self.operations.retain(|op,_|names.contains(op));
        self
    }
    pub async fn described(&self) -> Result<Self, Failure> {
        Self::discover(&self.endpoint()?, &self.component).await
    }
    pub async fn discover(endpoint: &Endpoint, expected_component: &str) -> Result<Self, Failure> {
        let discovery = describe(endpoint, expected_component).await?;
        let endpoint = endpoint.client_endpoint();
        let mut contracts = Vec::new();
        let mut operations = BTreeMap::new();
        for contract in discovery.contracts {
            let commands = contract.commands().map_err(|e| invalid("commands").native_error(&e))?;
            if commands.is_empty() { continue; }
            if contract.version != 1 || !matches!(contract.transport.as_str(),
                "json-lines" | "stdin-json-line/stdout-json-line" | "stdin-json-line")
                || !matches!(contract.configuration_location.as_str(),
                    "config" | "request.config" | "request-config-and-environment") {
                return Err(invalid("contract transport"));
            }
            let default = vec!["invoke".to_string()];
            let invocation = endpoint.discovery.as_ref().map(|d|d.invocation.as_slice()).unwrap_or(&default);
            if contract.invocation != invocation { return Err(invalid("contract.invocation")); }
            let response = contract.response.as_ref().ok_or_else(||invalid("contract.response"))?;
            for command in commands {
                let result = if let Some(schema) = response["x-mrc-operation-results"].get(command.operation) {
                    schema.clone()
                } else {
                    // A native per-operation contract uses its ordinary Product.
                    let mut schema = response.get("properties").and_then(|p|p.get("result"))
                        .filter(|s|s.is_object()).cloned().ok_or_else(||invalid("operation result schema"))?;
                    if let Some(defs) = response.get("$defs") { schema["$defs"] = defs.clone(); }
                    schema
                };
                let op = Operation {
                    result: jsonschema::validator_for(&result).map_err(|_|invalid("operation result schema"))?,
                    max_input: usize::try_from(contract.max_input_bytes).unwrap_or(PRODUCT_LIMIT).min(PRODUCT_LIMIT),
                    max_output: usize::try_from(contract.max_output_bytes.ok_or_else(||invalid("max_output_bytes"))?)
                        .unwrap_or(PRODUCT_LIMIT).min(PRODUCT_LIMIT),
                };
                if operations.insert(command.operation.to_owned(), op).is_some() { return Err(invalid("duplicate operation")); }
            }
            contracts.push(contract);
        }
        Ok(Self { endpoint:Some(endpoint), component:discovery.component.id, report_component:discovery.component.executable, contracts, operations })
    }
    pub fn component(&self) -> &str { &self.component }
    pub fn capabilities(&self) -> Vec<protocol::commands::Capability<'_>> {
        self.contracts.iter().flat_map(|c| c.capabilities().expect("validated command catalogue")).collect()
    }
    pub fn commands(&self) -> Vec<protocol::commands::Command<'_>> {
        self.contracts.iter().flat_map(|c|c.commands().expect("validated command catalogue")).collect()
    }
    pub async fn call(&self, operation:&str, input:Value, config:Value, trace:protocol::TraceId) -> Result<Value,Failure> {
        self.call_cancellable(operation,input,config,trace,&CancellationToken::new()).await
    }
    pub async fn call_cancellable(&self, operation:&str, input:Value, config:Value,
        trace:protocol::TraceId, cancel:&CancellationToken) -> Result<Value,Failure> {
        let mut config=config;
        if self.component=="mrc-submit" && matches!(operation,"run"|"recover"|"consolidate"){
            for (key,name) in [("setup_endpoint","mrc-setup"),("auth_endpoint","mrc-auth"),("consolidate_endpoint","mrc-consolidate")] {
                if config.get(key).is_none(){
                    config[key]=json!(crate::runtime::endpoint(name)?);
                }
            }
        }
        let request=json!({"protocol":"mrc-component","version":1,"trace_id":trace,
            "request_id":trace.to_string(),"operation":operation,"input":input,"config":config});
        let endpoint=self.endpoint()?;
        let description=self.operations.get(operation);
        let limits=description.map(|op|(op.max_input,op.max_output)).unwrap_or((LIMIT,PRODUCT_LIMIT));
        component::call_command_cancellable(&endpoint,&self.report_component,request,limits,
            description.map(|op|&op.result),cancel).await
    }
}
