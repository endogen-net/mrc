//! Regenerate schema assets from authoritative Rust definitions.
use mrc_discovery_protocol::{report, schemas, interfaces::runtime_gate as gate};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas");
    for (name, schema) in [
        ("error-store-request", schemas::generated::<mrc_discovery_protocol::error_store::Request>()),
        ("error-store-reply", schemas::generated::<mrc_discovery_protocol::error_store::Reply>()),
        ("observed-reports", schemas::generated::<mrc_discovery_protocol::observation::ObservedReports>()),
        ("runtime-gate-request",schemas::generated::<gate::Request>()),
        ("runtime-gate-reply",schemas::generated::<gate::Reply>()),
        ("runtime-gate-config",schemas::generated::<gate::Config>()),
        ("runtime-invoke-request",schemas::generated::<gate::AdapterRequest>()),
        ("output", schemas::output()),
        ("request", schemas::request()), ("product", schemas::product()),
        ("message", report::schema()), ("observation", schemas::observation()),
        ("discovery", schemas::discovery()), ("execution", schemas::execution()),
    ] {
        std::fs::write(directory.join(format!("{name}.json")), format!("{}\n", serde_json::to_string_pretty(&schema)?))?;
    }
    Ok(())
}
