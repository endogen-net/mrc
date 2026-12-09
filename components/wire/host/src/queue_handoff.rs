//! Atomic storage transitions used by the Host drain. These use the standard
//! component request and product alongside the public submission commands.
use super::queue::{QueuedSubmission, QueueItemPreview};
use crate::{TraceId, validation::{Invalid, Validate}};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="operation", rename_all="snake_case", deny_unknown_fields)]
pub enum Command {
    QueueAppendPackage { submission: QueuedSubmission },
    QueueSnapshot { queue_id: String, after_number: i64, limit: usize },
    QueueTake { queue_id: String },
    QueueMarkSettled { item_id: TraceId },
    QueueMarkInterrupted { item_id: TraceId },
    QueueMarkStopping { item_id: TraceId },
    QueueOriginal { item_id: TraceId },
    QueueHasHandoff { queue_id: String, item_id: TraceId },
    QueueRestoreHandoff { previous: TraceId, submission: QueuedSubmission },
    QueueResumeHandoff { previous: TraceId, submission: QueuedSubmission },
}

impl Validate for Command {
    fn validate(&self) -> Result<(), Invalid> {
        use Command::*;
        match self {
            QueueSnapshot { queue_id, after_number, limit } => {
                crate::validation::identifier(queue_id)?;
                super::host::validate_queue_page(*after_number, *limit)
            }
            QueueTake { queue_id } | QueueHasHandoff { queue_id, .. } => crate::validation::identifier(queue_id),
            QueueAppendPackage { submission } | QueueRestoreHandoff { submission, .. }
                | QueueResumeHandoff { submission, .. } => submission.validate(submission.trace()?),
            _ => Ok(()),
        }
    }
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub count: usize,
    pub more: bool,
    pub items: Vec<QueueItemPreview>,
    pub unresolved: Vec<TraceId>,
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag="type", rename_all="snake_case", deny_unknown_fields)]
pub enum Reply {
    Accepted {},
    Snapshot { snapshot: Snapshot },
    Taken { submission: Option<QueuedSubmission> },
    Original { text: String, stop: Option<String> },
    Handoff { retained: bool },
}
pub fn response_schema() -> serde_json::Value {
    let mut schema=crate::schemas::product();
    let generated=crate::schemas::generated::<Reply>();
    for (operation,kind) in [("queue_append_package","accepted"),("queue_snapshot","snapshot"),
        ("queue_take","taken"),("queue_mark_settled","accepted"),("queue_mark_interrupted","accepted"),
        ("queue_mark_stopping","accepted"),("queue_original","original"),("queue_has_handoff","handoff"),
        ("queue_restore_handoff","accepted"),("queue_resume_handoff","accepted")] {
        let mut variant=generated["oneOf"].as_array().unwrap().iter()
            .find(|v|v["properties"]["type"]["const"]==kind).unwrap().clone();
        if let Some(defs)=generated.get("$defs"){variant["$defs"]=defs.clone();}
        schema["x-mrc-operation-results"][operation]=variant;
    }
    schema
}
