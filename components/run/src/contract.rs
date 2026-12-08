//! Run entry and admission adapter; Wire owns input shapes and structural checks.
//! Prepared provider data and artifact semantics remain endpoint-owned.
use protocol::message::{ErrorCode, ErrorOutcome};
use crate::core_contract::Failure;
use protocol::{Component, Contract, Discovery};
use serde_json::{Value, json};

pub use protocol::interfaces::run::{INPUT_LIMIT, OUTPUT_LIMIT};
const DESCRIPTION: &str = "Coordinate one prepared model/tool run through explicitly configured executables, strictly sequentially. Optional per-turn credential acquisition through selected Auth; no retries, storage fallback or provider interpretation. Interrupted effects remain uncertain.";

/// Shared admission establishes wire invariants; Run owns the normalized request.
pub(crate) fn normalize(value: &mut Value) -> Result<(), Failure> {
    protocol::interfaces::run::normalize(value).map_err(|e| Failure {code:e.code,uncertain:e.uncertain,links:Default::default()})
}
pub enum Invocation {
    Describe,
    Invoke,
}
pub fn invocation() -> Invocation {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args == ["describe", "--json"] {
        return Invocation::Describe;
    }
    if args == ["invoke"] {
        return Invocation::Invoke;
    }
    if args == ["--help"] || args == ["-h"] {
        deliver_static(format!("mrc-run: {DESCRIPTION}\nUsage: mrc-run invoke | describe --json | --help | --version\n").as_bytes());
    }
    if args == ["--version"] || args == ["-V"] {
        deliver_static(format!("mrc-run {}\n",env!("CARGO_PKG_VERSION")).as_bytes());
    }
    let mut records = crate::records::Records::new();
    let delivered = records.error(ErrorCode::InvalidCli, "Invalid Run command line", ErrorOutcome::Rejected, false, None).is_ok();
    std::process::exit(if delivered {2} else {3});
}
fn deliver_static(bytes:&[u8])->! {
    let exit=match crate::records::deliver(1,bytes){Ok(())=>0,Err(error)=>{let _=crate::records::Records::new().error(ErrorCode::OutputDeliveryFailed,"Could not deliver the Run output",ErrorOutcome::DeliveryFailed,false,Some(Value::Object(mrc_reporting::io_facts(&error))));3}};
    std::process::exit(exit);
}
pub fn discovery() -> Discovery {
    let mut request = protocol::interfaces::run::request_schema();
    request["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    request["x-mrc-runtime-constraints"].as_array_mut().unwrap().extend([
        json!({"id":"endpoint-owned-prepared-data", "description":"Run enforces owned shape and limits; dependency owners validate provider and execution-host semantics."}),
        json!({"id":"terminal-outcomes", "description":"Exit 0 requires complete product and settled cleanup; 1 production failure/cancellation/limits, 2 rejection, 3 required delivery failure. Partial products are evidence, not completed answers."})
    ]);
    let configuration = request["properties"]["config"].clone();
    let contracts = [("run", vec!["invoke".into()])]
        .into_iter()
        .map(|(id, invocation)| Contract {
            owner: Some("run".into()),
            id: id.into(),
            version: 1,
            invocation,
            transport: "stdin-json-line".into(),
            max_input_bytes: INPUT_LIMIT as u64,
            max_output_bytes: Some((OUTPUT_LIMIT+crate::text::STREAM_LIMIT) as u64),
            response: Some(protocol::interfaces::run::stream_schema()),
            request: request.clone(),
            configuration: configuration.clone(),
            execution: Some(crate::records::execution_contract()), configuration_location: "request.config".into(),
        })
        .collect();
    Discovery {
        live_interfaces: vec![protocol::interfaces::run::live_description()],
        discovery_version: 2,
        component: Component { role: Some(protocol::ComponentRole::Run),
            id: "run".into(),
            executable: "mrc-run".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            description: DESCRIPTION.into(),
        },
        contracts,
    }
}

/// Clear temporary owned JSON strings after validation; never log concrete input.
pub(crate) fn erase(value: &mut Value) {
    use zeroize::Zeroize;
    match value {
        Value::String(s) => s.zeroize(),
        Value::Array(values) => values.iter_mut().for_each(erase),
        Value::Object(object) => object.values_mut().for_each(erase),
        _ => {}
    }
}

#[derive(Debug)]
pub struct Rejected {
    pub trace_id: Option<protocol::correlation::TraceId>,
    pub failure: Failure,
    pub request_id: Option<String>,
}
pub fn decode(bytes: &[u8]) -> Result<crate::protocol::Request, Rejected> {
    let value = protocol::codec::decode_value_detailed(bytes, INPUT_LIMIT).map_err(|error| {
        let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(None,None,None);
        let facts=json!({"validation":error.location(),"source_excluded":{"source":"request.stdin","reason":"credential-bearing input; bytes and value-bearing native message excluded"}}).as_object().unwrap().clone();
        let id=context.error("input_invalid","Request failed JSON decoding",facts,None,false).ok().map(|report|report.id().to_owned());
        Rejected {failure:Failure::new("input_invalid").caused(id),request_id:None,trace_id:None}
    })?;
    crate::protocol::Request::from_value(value).map_err(|failure| Rejected {failure,trace_id:None,request_id:None})
}
