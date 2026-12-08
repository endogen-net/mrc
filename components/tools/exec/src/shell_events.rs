//! Public shell-execution facts. Deliberately separate from restricted observations.
use mrc_discovery_protocol::{
    TraceId,
    output::{Kind, Target},
};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event<'a> {
    LaunchAttempted {
        shell: &'static str,
        command: &'a str,
        cwd: &'a Path,
    },
    Started,
    LaunchFailed {
        error: &'static str,
    },
    Completed {
        /// Spawn through observed process settlement, excluding subsequent output drain/delivery.
        elapsed_ms: Option<u64>,
        status: &'a crate::outcome::Status,
        error: Option<&'static str>,
        process_settled: Option<&'a Value>,
        exit_code: Option<&'a Value>,
        signal: Option<&'a Value>,
        effects_uncertain: bool,
    },
}

pub struct Publisher {
    publisher: crate::publication::Publisher,
    request_id: String,
}
impl Publisher {
    pub fn new(targets: &[Target], trace: TraceId, instance: &str, request_id: String) -> Self {
        Self {
            publisher: crate::publication::Publisher::new(
                targets,
                trace,
                "mrc-tool-exec",
                instance,
            ),
            request_id,
        }
    }
    pub fn emit(&self, event: Event<'_>) {
        #[derive(Serialize)]
        struct Record<'a> {
            request_id: &'a str,
            #[serde(flatten)]
            event: Event<'a>,
        }
        self.publisher.emit_surface(
            Kind::Data,
            "shell.execution",
            &Record {
                request_id: &self.request_id,
                event,
            },
        );
    }
    pub fn completed(&self, outcome: &crate::operation::Outcome) {
        self.emit(Event::Completed {
            elapsed_ms: outcome.elapsed_ms,
            status: &outcome.status,
            error: outcome.error,
            process_settled: outcome.output.get("process_settled"),
            exit_code: outcome.output.get("exit_code"),
            signal: outcome.output.get("signal"),
            effects_uncertain: outcome.uncertain,
        });
    }
}
