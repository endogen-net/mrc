//! Export schemas from authoritative Rust definitions to an explicit directory.
use mrc_discovery_protocol::{report, schemas, interfaces::runtime_gate as gate};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let directory = args.next().filter(|_| args.next().is_none()).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput,
            "usage: cargo run --example schemas -- OUTPUT_DIRECTORY")
    })?;
    let directory = std::path::PathBuf::from(directory);
    std::fs::create_dir_all(&directory)?;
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
