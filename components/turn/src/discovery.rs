//! Definition-only discovery. No operational adapters or probes are called here.
use mrc_turn::definitions::{MAX_INPUT_BYTES, WIRE_VERSION};
use protocol::interfaces::turn;
use protocol::{Component, Contract, Discovery};
use serde_json::json;

pub fn describe() -> Discovery {
    let contracts = [()]
        .into_iter()
        .map(|_| {
            let mut request = turn::request_schema();
            request["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
            let mut configuration = turn::configuration_schema();
            configuration["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
            Contract {
                owner: Some("turn".into()),
                id: "turn".into(),
                version: WIRE_VERSION,
                invocation: vec!["invoke".into()],
                transport: "stdin-json-line".into(),
                max_input_bytes: MAX_INPUT_BYTES,
                max_output_bytes: Some(mrc_turn::definitions::MAX_OUTPUT_BYTES + mrc_turn::definitions::MAX_STREAM_BYTES as u64),
                response: Some(mrc_turn::contract::response_schema()),
                request,
                configuration,
                execution: Some(serde_json::from_value(crate::records::metadata()).expect("execution metadata")), configuration_location: "config".into(),
            }
        })
        .collect();
    Discovery {
        live_interfaces: vec![],
        discovery_version: 2,
        component: Component { role: Some(protocol::ComponentRole::Turn),
            id: "turn".into(), executable: "mrc-turn".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            description: "One caller-prepared, caller-authenticated OpenAI Responses request. No tool execution, credential acquisition, run loop or storage.".into(),
        },
        contracts,
    }
}
