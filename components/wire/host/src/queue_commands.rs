//! Queue-owned submission data operations, independent of the process hosting Store.
use super::queue::{collection_name, Collection, CollectionChange, DestinationPolicy, TransferSelection};
use crate::{TraceId, validation::{Invalid, Validate}};
use serde::{Deserialize, Serialize};

pub const SUBMISSION_INTERFACE: &str = "mrc-queue-submissions";

#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubmissionCommand {
    /// Create a collection; does not associate it with a Goal or start work.
    QueueCreate { #[serde(default)] name: Option<String> },
    /// Read metadata for explicitly selected collections.
    QueueCollections { queue_ids: Vec<String> },
    /// Rename a collection using its observed metadata revision.
    QueueRename { queue_id: String, name: Option<String>, expected_revision: i64 },
    /// Atomically transfer pending unreserved items, preserving identity and order.
    QueueMove { source_queue_id: String, destination_queue_id: String,
        selection: TransferSelection, destination_policy: DestinationPolicy },
    /// Atomically clear eligible items; does not delete State history or cancel work.
    QueueClear { queue_id: String },
    /// Read bounded retained submission or handoff bytes, without extracting work.
    QueueRead { queue_id: String, invocation_id: TraceId, offset: usize, max_bytes: usize },
    /// Soft-delete an eligible item; interrupted recording requires Submit composition.
    QueueDelete { queue_id: String, number: i64 },
    /// Restore a retained deleted item without starting work.
    QueueRestore { queue_id: String, number: i64 },
    /// Replace a pending package under its original identity and expected text.
    QueueReplace { queue_id: String, number: i64, expected_trace_id: TraceId,
        expected_text: String, submission: super::queue::QueuedSubmission },
    /// Reserve an ordered set of pending items for an explicit owner.
    QueueReserve { queue_id: String, owner_id: TraceId, items: Vec<TraceId> },
    /// Confirm the exact ordered pending reservation set, without mutation.
    QueueCheckReservations { queue_id: String, owner_id: TraceId, items: Vec<TraceId> },
    /// Activate the next item of an owner's reservation; does not admit execution.
    QueueActivate { queue_id: String, owner_id: TraceId, item_id: TraceId },
    /// Remove a completed active reservation item; no execution or result inference.
    QueueComplete { queue_id: String, owner_id: TraceId, item_id: TraceId },
    /// Release an owner's eligible reservations without starting work.
    QueueRelease { queue_id: String, owner_id: TraceId },
    /// Query a producer origin identity in retained submissions and handoffs.
    QueueContainsOrigin { queue_id: String, origin_id: TraceId },
}

impl Validate for SubmissionCommand {
    fn validate(&self) -> Result<(), Invalid> {
        use crate::validation::identifier;
        match self {
            Self::QueueCreate { name } => collection_name(name.as_deref()),
            Self::QueueCollections { queue_ids } => {
                if queue_ids.is_empty() || queue_ids.len() > 64 { return Err(Invalid("invalid collection lookup")); }
                for id in queue_ids { identifier(id)?; }
                Ok(())
            }
            Self::QueueRename { queue_id, name, expected_revision } => {
                identifier(queue_id)?;
                collection_name(name.as_deref())?;
                if *expected_revision < 0 || *expected_revision == i64::MAX { return Err(Invalid("invalid collection revision")); }
                Ok(())
            }
            Self::QueueMove { source_queue_id, destination_queue_id, selection, .. } => {
                identifier(source_queue_id)?;
                identifier(destination_queue_id)?;
                selection.validate()
            }
            Self::QueueRead { queue_id, offset, max_bytes, .. } => {
                identifier(queue_id)?;
                if *offset > super::host::MAX_REQUEST || !(1..=65536).contains(max_bytes) { return Err(Invalid("invalid queue byte bounds")); }
                Ok(())
            }
            Self::QueueDelete { queue_id, number } | Self::QueueRestore { queue_id, number } => {
                identifier(queue_id)?;
                if *number < 1 { return Err(Invalid("invalid queue item number")); }
                Ok(())
            }
            Self::QueueReplace { queue_id, number, expected_trace_id, expected_text, submission } => {
                identifier(queue_id)?;
                submission.validate(*expected_trace_id)?;
                if *number < 1 || expected_text.len() > super::host::MAX_PROMPT || submission.queue_id != *queue_id {
                    return Err(Invalid("invalid queue replacement"));
                }
                Ok(())
            }
            Self::QueueReserve { queue_id, items, .. } | Self::QueueCheckReservations { queue_id, items, .. } => {
                identifier(queue_id)?;
                if items.is_empty() || items.len() > 128 || items.iter().enumerate().any(|(i, id)| items[..i].contains(id)) {
                    return Err(Invalid("invalid reserved item selection"));
                }
                Ok(())
            }
            Self::QueueClear { queue_id } | Self::QueueActivate { queue_id, .. } | Self::QueueComplete { queue_id, .. }
                | Self::QueueRelease { queue_id, .. } | Self::QueueContainsOrigin { queue_id, .. } => identifier(queue_id),
        }
    }
}

impl SubmissionCommand {
    pub fn is_write(&self) -> bool {
        !matches!(self, Self::QueueCollections { .. } | Self::QueueRead { .. }
            | Self::QueueContainsOrigin { .. } | Self::QueueCheckReservations { .. })
    }
    /// Request/result correlation belongs to Queue, not each frontend adapter.
    pub fn validate_result(&self, result: &SubmissionResult) -> Result<(), Invalid> {
        self.validate()?;
        result.validate()?;
        let matches = match (self, result) {
            (Self::QueueCreate { .. }, SubmissionResult::Created { .. }) => true,
            (Self::QueueCollections { queue_ids }, SubmissionResult::Collections { collections }) =>
                collections.len() == queue_ids.len() && collections.iter().zip(queue_ids).all(|(c, id)| &c.queue_id == id),
            (Self::QueueRename { queue_id, name, expected_revision }, SubmissionResult::Collections { collections }) =>
                collections.len() == 1 && &collections[0].queue_id == queue_id && &collections[0].name == name
                    && expected_revision.checked_add(1) == Some(collections[0].revision),
            (Self::QueueClear { queue_id }, SubmissionResult::Changed { result: CollectionChange::Cleared { queue_id: returned, .. } }) => queue_id == returned,
            (Self::QueueMove { source_queue_id, destination_queue_id, selection, .. },
                SubmissionResult::Changed { result: CollectionChange::Transferred { source_queue_id: source, destination_queue_id: destination, items } }) =>
                source_queue_id == source && destination_queue_id == destination && match selection {
                    TransferSelection::All => true,
                    TransferSelection::Items { item_ids } => items.len() == item_ids.len() && items.iter().all(|item| item_ids.contains(&item.item_id)),
                },
            (Self::QueueClear { .. } | Self::QueueMove { .. }, SubmissionResult::Changed { result: CollectionChange::Rejected { .. } }) => true,
            (Self::QueueRead { queue_id, invocation_id, offset, max_bytes }, SubmissionResult::Bytes {
                queue_id: returned, invocation_id: id, offset: start, bytes, .. }) =>
                queue_id == returned && invocation_id == id && offset == start && bytes.len() <= *max_bytes,
            (Self::QueueContainsOrigin { queue_id, origin_id }, SubmissionResult::Origin { queue_id: returned, origin_id: id, .. }) =>
                queue_id == returned && origin_id == id,
            (Self::QueueDelete { queue_id, .. } | Self::QueueRestore { queue_id, .. } | Self::QueueReplace { queue_id, .. }
                | Self::QueueReserve { queue_id, .. } | Self::QueueCheckReservations { queue_id, .. }
                | Self::QueueActivate { queue_id, .. } | Self::QueueComplete { queue_id, .. } | Self::QueueRelease { queue_id, .. },
                SubmissionResult::Accepted { queue_id: returned }) => queue_id == returned,
            _ => false,
        };
        if matches { Ok(()) } else { Err(Invalid("Queue submission result does not match request")) }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubmissionResult {
    #[serde(rename = "queue_created")]
    Created { queue_id: String },
    #[serde(rename = "queue_collections")]
    Collections { collections: Vec<Collection> },
    #[serde(rename = "queue_changed")]
    Changed { result: CollectionChange },
    Accepted { queue_id: String },
    Bytes { queue_id: String, invocation_id: TraceId, offset: usize, total_bytes: usize, bytes: Vec<u8>, handoff: bool },
    Origin { queue_id: String, origin_id: TraceId, present: bool },
}

impl Validate for SubmissionResult {
    fn validate(&self) -> Result<(), Invalid> {
        match self {
            Self::Created { queue_id } | Self::Accepted { queue_id } | Self::Origin { queue_id, .. } => crate::validation::identifier(queue_id),
            Self::Collections { collections } => {
                if collections.len() > 64 { return Err(Invalid("collection response bound")); }
                for collection in collections { collection.validate()?; }
                Ok(())
            }
            Self::Changed { result } => result.validate(),
            Self::Bytes { queue_id, offset, total_bytes, bytes, .. } => {
                crate::validation::identifier(queue_id)?;
                if *total_bytes > super::host::MAX_REQUEST || bytes.len() > 65536 || *offset > *total_bytes
                    || bytes.len() > total_bytes - offset || (bytes.is_empty() && offset < total_bytes) {
                    return Err(Invalid("invalid queue bytes"));
                }
                Ok(())
            }
        }
    }
}

/// Project the authoritative enum into the ordinary component request envelope.
pub fn submission_requests<C: schemars::JsonSchema>() -> serde_json::Value {
    crate::commands::project_requests::<SubmissionCommand, C>()
}

pub fn submission_response_schema() -> serde_json::Value {
    let generated = crate::schemas::generated::<SubmissionResult>();
    let mut response = crate::schemas::product();
    let mut results = serde_json::Map::new();
    for (operation, kind) in [("queue_create", "queue_created"), ("queue_collections", "queue_collections"),
        ("queue_rename", "queue_collections"), ("queue_move", "queue_changed"), ("queue_clear", "queue_changed"),
        ("queue_read", "bytes"), ("queue_contains_origin", "origin"), ("queue_delete", "accepted"),
        ("queue_restore", "accepted"), ("queue_replace", "accepted"), ("queue_reserve", "accepted"),
        ("queue_check_reservations", "accepted"), ("queue_activate", "accepted"), ("queue_complete", "accepted"), ("queue_release", "accepted")] {
        let mut schema = generated["oneOf"].as_array().expect("SubmissionResult enum").iter()
            .find(|variant| variant["properties"]["type"]["const"] == kind).expect("Queue result variant").clone();
        if let Some(defs) = generated.get("$defs") { schema["$defs"] = defs.clone(); }
        results.insert(operation.into(), schema);
    }
    response["x-mrc-operation-results"] = serde_json::Value::Object(results);
    response
}
