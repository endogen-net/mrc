//! Atomic collection metadata and transfers. Submission identity and settings survive moves.
use super::*;
use mrc_discovery_protocol::interfaces::queue::{Collection,CollectionChange,ChangeRejection,DestinationPolicy,MovedItem,TransferSelection};

impl Store {
    pub fn collections(&self, ids:&[String])->io::Result<Vec<Collection>> {
        if ids.is_empty()||ids.len()>64 {return Err(io::Error::new(io::ErrorKind::InvalidInput,"invalid collection lookup"));}
        ids.iter().map(|id| {
            self.require_queue(id)?;
            self.db.query_row("SELECT name,revision,(SELECT count(*) FROM items WHERE queue_id=?1 AND state!='deleted') FROM counters WHERE queue_id=?1",[id],|r|Ok(Collection{queue_id:id.clone(),name:r.get(0)?,revision:r.get(1)?,live_count:r.get::<_,i64>(2)? as usize})).map_err(native)
        }).collect()
    }

    pub fn rename_collection(&mut self, id:&str, name:Option<&str>, expected_revision:i64)->io::Result<bool> {
        self.require_queue(id)?;
        mrc_discovery_protocol::interfaces::queue::collection_name(name).map_err(native)?;
        if expected_revision<0||expected_revision==i64::MAX {return Err(io::Error::new(io::ErrorKind::InvalidInput,"invalid or exhausted collection revision"));}
        self.db.execute("UPDATE counters SET name=?2,revision=revision+1 WHERE queue_id=?1 AND revision=?3",params![id,name,expected_revision]).map(|n|n==1).map_err(native)
    }

    pub fn transfer(&mut self, source:&str, destination:&str, selection:&TransferSelection, policy:DestinationPolicy)->io::Result<CollectionChange> {
        self.require_queue(source)?;self.require_queue(destination)?;
        selection.validate().map_err(native)?;
        let reject=|reason|Ok(CollectionChange::Rejected{reason});
        if source==destination{return reject(ChangeRejection::SameCollection);}
        let tx=self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(native)?;
        if policy==DestinationPolicy::RequireEmpty {
            let occupied:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM items WHERE queue_id=?1 AND state!='deleted')",[destination],|r|r.get(0)).map_err(native)?;
            if occupied{return reject(ChangeRejection::DestinationNotEmpty);}
        }
        let rows={
            let mut q=tx.prepare("SELECT number,trace,package,state,EXISTS(SELECT 1 FROM reservations WHERE trace=items.trace) FROM items WHERE queue_id=?1 AND state!='deleted' ORDER BY number").map_err(native)?;
            q.query_map([source],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,bool>(4)?))).map_err(native)?.collect::<std::result::Result<Vec<_>,_>>().map_err(native)?
        };
        let mut chosen=Vec::new();
        for (number,id,package,state,reserved) in rows {
            let id:TraceId=id.parse().map_err(native)?;
            if matches!(selection,TransferSelection::Items{item_ids} if !item_ids.contains(&id)){continue;}
            if state!="pending"||reserved{return reject(ChangeRejection::ItemsBlocked);}
            chosen.push((number,id,package));
        }
        if matches!(selection,TransferSelection::Items{item_ids} if chosen.len()!=item_ids.len()){return reject(ChangeRejection::ItemsNotFound);}
        let mut next:i64=tx.query_row("SELECT next FROM counters WHERE queue_id=?1",[destination],|r|r.get(0)).map_err(native)?;
        let mut items=Vec::new();
        for (number,id,package) in chosen {
            let mut submission:QueuedSubmission=serde_json::from_str(&package).map_err(native)?;
            submission.queue_id=destination.into();submission.validate(id).map_err(native)?;
            let package=serde_json::to_string(&submission).map_err(native)?;
            tx.execute("UPDATE items SET queue_id=?2,number=?3,package=?4 WHERE trace=?1",params![id.to_string(),destination,next,package]).map_err(native)?;
            items.push(MovedItem{item_id:id,source_number:number,destination_number:next});
            next=next.checked_add(1).ok_or_else(||io::Error::other("queue numbering exhausted"))?;
        }
        tx.execute("UPDATE counters SET next=?2 WHERE queue_id=?1",params![destination,next]).map_err(native)?;
        // Do not clean the source: unselected tombstones/reservations are not
        // part of this transfer and may still be referenced by Flow.
        tx.commit().map_err(native)?;
        Ok(CollectionChange::Transferred{source_queue_id:source.into(),destination_queue_id:destination.into(),items})
    }

    /// Clear pending, unreserved work only; any blocker rejects the whole operation.
    /// Ordinary empty-queue cleanup removes tombstones: a full clear is not undoable.
    pub fn clear_collection(&mut self, id:&str)->io::Result<CollectionChange> {
        self.require_queue(id)?;
        let tx=self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(native)?;
        let blocked:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM items WHERE queue_id=?1 AND ((state!='deleted' AND state!='pending') OR EXISTS(SELECT 1 FROM reservations WHERE trace=items.trace)))",[id],|r|r.get(0)).map_err(native)?;
        if blocked{return Ok(CollectionChange::Rejected{reason:ChangeRejection::ItemsBlocked});}
        let count:i64=tx.query_row("SELECT count(*) FROM items WHERE queue_id=?1 AND state!='deleted'",[id],|r|r.get(0)).map_err(native)?;
        tx.execute("UPDATE items SET state='deleted' WHERE queue_id=?1",[id]).map_err(native)?;
        Self::cleanup(&tx,id)?;
        tx.commit().map_err(native)?;
        Ok(CollectionChange::Cleared{queue_id:id.into(),removed_count:count as usize})
    }
}
