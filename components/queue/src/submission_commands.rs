//! Queue-owned data dispatch. Hosting and drain policy remain outside this module.
use super::submissions::Store;
use mrc_discovery_protocol::interfaces::queue::{SubmissionCommand as Command, SubmissionResult as Reply};
use std::io;
use mrc_discovery_protocol::validation::Validate;

impl Store {
    pub fn submission_command(&mut self, command: Command) -> io::Result<Reply> {
        command.validate().map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        match command {
            Command::QueueCreate { name } => {
                self.create_collection(name.as_deref()).map(|queue_id| Reply::Created { queue_id })
            }
            Command::QueueCollections { queue_ids } => {
                self.collections(&queue_ids).map(|collections| Reply::Collections { collections })
            }
            Command::QueueRename { queue_id, name, expected_revision } => {
                if !self.rename_collection(&queue_id, name.as_deref(), expected_revision)? {
                    return Err(io::Error::new(io::ErrorKind::AlreadyExists, "collection revision conflict"));
                }
                self.collections(&[queue_id]).map(|collections| Reply::Collections { collections })
            }
            Command::QueueMove { source_queue_id, destination_queue_id, selection, destination_policy } => {
                self.transfer(&source_queue_id, &destination_queue_id, &selection, destination_policy)
                    .map(|result| Reply::Changed { result })
            }
            Command::QueueClear { queue_id } => {
                self.clear_collection(&queue_id).map(|result| Reply::Changed { result })
            }
            Command::QueueRead { queue_id, invocation_id, offset, max_bytes } => {
                match self.read(&queue_id, invocation_id, offset, max_bytes)? {
                    Some((total_bytes, bytes, handoff)) if offset <= total_bytes =>
                        Ok(Reply::Bytes { queue_id, invocation_id, offset, total_bytes, bytes, handoff }),
                    Some(_) => Err(io::Error::new(io::ErrorKind::InvalidInput, "offset exceeds retained package")),
                    None => Err(io::Error::new(io::ErrorKind::NotFound, "retained package not found")),
                }
            }
            Command::QueueContainsOrigin { queue_id, origin_id } => {
                let present = self.contains_origin(&queue_id, origin_id)?;
                Ok(Reply::Origin { queue_id, origin_id, present })
            }
            Command::QueueDelete { queue_id, number } => {
                accepted(queue_id.clone(), self.delete(&queue_id, number, false)?)
            }
            Command::QueueRestore { queue_id, number } => {
                accepted(queue_id.clone(), self.delete(&queue_id, number, true)?)
            }
            Command::QueueReplace { queue_id, number, expected_trace_id, expected_text, submission } => {
                accepted(queue_id.clone(), self.replace(&queue_id, number, expected_trace_id, &expected_text, &submission)?)
            }
            Command::QueueReserve { queue_id, owner_id, items } => {
                accepted(queue_id.clone(), self.reserve(&queue_id, owner_id, &items)?)
            }
            Command::QueueCheckReservations { queue_id, owner_id, items } => {
                accepted(queue_id.clone(), self.check_reservations(&queue_id, owner_id, &items)?)
            }
            Command::QueueActivate { queue_id, owner_id, item_id } => {
                accepted(queue_id.clone(), self.activate(&queue_id, owner_id, item_id)?)
            }
            Command::QueueComplete { queue_id, owner_id, item_id } => {
                accepted(queue_id.clone(), self.complete_reserved(&queue_id, owner_id, item_id)?)
            }
            Command::QueueRelease { queue_id, owner_id } => {
                accepted(queue_id.clone(), self.release_reserved(&queue_id, owner_id)?)
            }
        }
    }
}

fn accepted(queue_id: String, changed: bool) -> io::Result<Reply> {
    if changed { Ok(Reply::Accepted { queue_id }) }
    else { Err(io::Error::new(io::ErrorKind::AlreadyExists, "item state or reservation conflict")) }
}
