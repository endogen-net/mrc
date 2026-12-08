//! Public tool activity, separate from restricted progress/diagnostic observations.
use protocol::{TraceId, output::Target};

pub fn connect(targets: &[Target], trace: TraceId) -> Option<mrc_output::Publisher> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).ok()?;
    let instance = uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .to_string();
    Some(mrc_output::Publisher::new(
        targets,
        trace,
        "mrc-execute",
        &instance,
    ))
}
