//! Operation schemas derive from the exact normalized operation types used at input.
use mrc_discovery_protocol::{Component, Contract, Discovery};
pub fn describe() -> Discovery {
    let request = mrc_discovery_protocol::interfaces::goal::request_schema();
    let response = mrc_discovery_protocol::interfaces::goal::response_schema();
    Discovery {
        live_interfaces: vec![],
        discovery_version: 2,
        component: Component { role: Some(mrc_discovery_protocol::ComponentRole::Goal), id: crate::contract::COMPONENT.into(), executable: crate::contract::COMPONENT.into(), version: env!("CARGO_PKG_VERSION").into(), description: crate::contract::DESCRIPTION.into() },
        contracts: vec![Contract {
            owner: Some("goal".into()),
            id: crate::contract::COMPONENT.into(), version: 1, invocation: vec!["invoke".into()],
            transport: "json-lines".into(), max_input_bytes: crate::session::MAX_REQUEST as u64,
            max_output_bytes: Some(crate::session::MAX_RESPONSE as u64), response: Some(response),
            request,
            configuration: mrc_discovery_protocol::schemas::generated::<crate::contract::Config>(),
            execution: Some(crate::contract::execution()), configuration_location: "config".into(),
        }],
    }
}
