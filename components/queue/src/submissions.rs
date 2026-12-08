//! Durable pending client packages. Host owns drain mode and admission; Queue
//! owns ordering, extraction and preservation of the cross-owner handoff bytes.
//! This store is intentionally distinct from legacy text-only queues: no recipe
//! can be inferred for an old prompt and no implicit migration is performed.
use mrc_discovery_protocol::{
    TraceId,
    interfaces::queue::{QueueItemPreview, QueuedSubmission},
};
use mrc_reporting::sqlite::{Connection,OptionalExtension};
use rusqlite::params;
#[path="submission_collections.rs"]
mod collections;
use std::{
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

pub struct Store {
    db: Connection,
    _lock: std::fs::File,
}
pub use mrc_discovery_protocol::interfaces::queue_handoff::Snapshot;
fn native(error: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::other(error)
}
impl Store {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::other("queue database must be absolute"));
        }
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path.with_extension("queue-lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let created = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e),
        };
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.nlink() != 1 || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::other("queue requires a private regular file"));
        }
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(native)?;
        let db=db.with_owner(mrc_reporting::Reporter::new("mrc-queue",env!("CARGO_PKG_VERSION")).context(None,None,Some("storage".into())));
        db.busy_timeout(std::time::Duration::from_millis(50))
            .map_err(native)?;
        db.execute_batch("PRAGMA synchronous=FULL;")
            .map_err(native)?;
        if created {
            db.execute_batch("BEGIN IMMEDIATE;
 PRAGMA application_id=1297236810; PRAGMA user_version=8;
 CREATE TABLE items(queue_id TEXT NOT NULL,number INTEGER NOT NULL,trace TEXT NOT NULL UNIQUE,package TEXT NOT NULL,state TEXT NOT NULL,stop TEXT,original TEXT NOT NULL,PRIMARY KEY(queue_id,number));
 CREATE TABLE reservations(trace TEXT PRIMARY KEY,owner TEXT NOT NULL,current INTEGER NOT NULL DEFAULT 0);
 CREATE TABLE completions(queue_id TEXT NOT NULL,owner TEXT NOT NULL,trace TEXT PRIMARY KEY);
 CREATE TABLE counters(queue_id TEXT PRIMARY KEY,next INTEGER NOT NULL,name TEXT,revision INTEGER NOT NULL DEFAULT 0);
 COMMIT;").map_err(native)?;
        }
        let app: i64 = db
            .query_row("PRAGMA application_id", [], |r| r.get(0))
            .map_err(native)?;
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(native)?;
        if app != 1297236810 || version != 8 {
            return Err(io::Error::other(
                "unsupported submission queue database; no automatic migration",
            ));
        }
        Ok(Self { db, _lock: lock })
    }
    /// Allocate an independent collection, retained even when it has no items.
    pub fn create_queue(&mut self) -> io::Result<String> {
        self.create_collection(None)
    }
    pub fn create_collection(&mut self, name:Option<&str>) -> io::Result<String> {
        mrc_discovery_protocol::interfaces::queue::collection_name(name).map_err(native)?;
        let count:i64=self.db.query_row("SELECT count(*) FROM counters",[],|r|r.get(0)).map_err(native)?;
        if count>=1024 { return Err(io::Error::other("Queue collection capacity exceeded")); }
        let id=uuid::Uuid::new_v4().to_string();
        self.db.execute("INSERT INTO counters(queue_id,next,name) VALUES(?1,1,?2)",params![id,name]).map_err(native)?;
        Ok(id)
    }
    pub fn require_queue(&self, queue_id:&str) -> io::Result<()> {
        mrc_discovery_protocol::interfaces::state::identifier(queue_id).map_err(native)?;
        let exists:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM counters WHERE queue_id=?1)",[queue_id],|r|r.get(0)).map_err(native)?;
        if !exists { return Err(io::Error::new(io::ErrorKind::NotFound,"Queue collection not found")); }
        Ok(())
    }
    pub fn append(&mut self, trace: TraceId, submission: &QueuedSubmission) -> io::Result<()> {
        self.require_queue(&submission.queue_id)?;
        submission.validate(trace).map_err(native)?;
        let completed:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM completions WHERE trace=?1)",[trace.to_string()],|r|r.get(0)).map_err(native)?;
        if completed{return Err(io::Error::other("completed Queue identity cannot be reused"));}
        let package = serde_json::to_string(submission).map_err(native)?;
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(native)?;
        let (count, bytes): (i64, i64) = tx
            .query_row(
                "SELECT count(*),coalesce(sum(length(CAST(package AS BLOB))),0) FROM items",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(native)?;
        if count >= 1024 || bytes + package.len() as i64 > 256 * 1024 * 1024 {
            return Err(io::Error::other("submission queue capacity exceeded"));
        }
        let number: i64 = tx
            .query_row(
                "SELECT next FROM counters WHERE queue_id=?1",
                [&submission.queue_id],
                |r| r.get(0),
            )
            .map_err(native)?;
        tx.execute(
            "INSERT INTO items VALUES(?1,?2,?3,?4,'pending',NULL,?5)",
            params![
                submission.queue_id,
                number,
                trace.to_string(),
                package,
                submission.text
            ],
        )
        .map_err(native)?;
        tx.execute(
            "UPDATE counters SET next=next+1 WHERE queue_id=?1",
            [&submission.queue_id],
        )
        .map_err(native)?;
        tx.commit().map_err(native)
    }
    /// Read-only producer lookup across all outstanding rows, not the preview page.
    /// The producer decides whether this fact should suppress another addition.
    pub fn contains_origin(&self, queue_id: &str, origin: TraceId) -> io::Result<bool> {
        self.require_queue(queue_id)?;
        let mut query = self.db.prepare("SELECT package FROM items WHERE queue_id=?1 AND state!='deleted'").map_err(native)?;
        let rows = query.query_map([queue_id], |r| r.get::<_, String>(0)).map_err(native)?;
        for row in rows {
            let submission: QueuedSubmission = serde_json::from_str(&row.map_err(native)?).map_err(native)?;
            if submission.origin_id == Some(origin) { return Ok(true); }
        }
        Ok(false)
    }
    pub fn snapshot(&mut self, queue_id: &str) -> io::Result<Snapshot> {
        self.require_queue(queue_id)?;
        self.snapshot_page(queue_id, 0, mrc_discovery_protocol::interfaces::host::queue_page_limit())
    }
    /// Keyset page in stable item-number order. Each call observes current state, not a frozen queue.
    pub fn snapshot_page(&mut self, queue_id: &str, after_number: i64, limit: usize) -> io::Result<Snapshot> {
        self.require_queue(queue_id)?;
        mrc_discovery_protocol::interfaces::host::validate_queue_page(after_number, limit).map_err(native)?;
        let count: i64 = self
            .db
            .query_row(
                "SELECT count(*) FROM items WHERE queue_id=?1 AND state='pending' AND NOT EXISTS(SELECT 1 FROM reservations WHERE trace=items.trace AND current=1)",
                [queue_id],
                |r| r.get(0),
            )
            .map_err(native)?;
        let mut query=self.db.prepare("SELECT number,trace,package,state,stop FROM items WHERE queue_id=?1 AND number>?2 ORDER BY number LIMIT ?3").map_err(native)?;
        let rows = query
            .query_map(params![queue_id, after_number, (limit + 1) as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(native)?;
        let mut items = Vec::new();
        for row in rows {
            let (position, id, package, mut state, stop) = row.map_err(native)?;
            if state == "pending" {
                let current:Option<bool>=self.db.query_row("SELECT current FROM reservations WHERE trace=?1",[&id],|r|r.get(0)).optional().map_err(native)?;
                if let Some(current)=current {state=if current {"reserved current"} else {"reserved"}.into();}
            }
            let submission: QueuedSubmission = serde_json::from_str(&package).map_err(native)?;
            let prompt = &submission.text;
            items.push(QueueItemPreview {
                invocation_id: id.parse().map_err(native)?,
                position,
                state: if state == "in_flight" && stop.is_some() {
                    "stop_requested".into()
                } else {
                    state
                },
                prompt_prefix: prompt.chars().take(160).collect(),
                prompt_truncated: prompt.chars().count() > 160,
            });
        }
        let unresolved = {
            let mut q = self
                .db
                .prepare(
                    "SELECT trace FROM items WHERE queue_id=?1 AND state='in_flight' ORDER BY number",
                )
                .map_err(native)?;
            q.query_map([queue_id], |r| r.get::<_, String>(0))
                .map_err(native)?
                .map(|r| r.map_err(native)?.parse().map_err(native))
                .collect::<io::Result<Vec<_>>>()?
        };
        let more = items.len() > limit;
        items.truncate(limit);
        Ok(Snapshot {
            count: count as usize,
            more,
            items,
            unresolved,
        })
    }
    /// Reserve existing ordered pending inputs. Queue has no knowledge of verdicts.
    pub fn reserve(&mut self, queue_id: &str, owner: TraceId, items: &[TraceId]) -> io::Result<bool> {
        self.require_queue(queue_id)?;
        let tx = self.db.transaction().map_err(native)?;
        let receipts:i64=tx.query_row("SELECT count(*) FROM completions",[],|r|r.get(0)).map_err(native)?;
        let reserved:i64=tx.query_row("SELECT count(*) FROM reservations",[],|r|r.get(0)).map_err(native)?;
        if receipts+reserved+items.len() as i64>131072{return Err(io::Error::other("Queue completion receipt capacity reached; new reservations refused"));}
        let mut previous = 0;
        for id in items {
            let number: Option<i64> = tx.query_row("SELECT number FROM items WHERE queue_id=?1 AND trace=?2 AND state='pending' AND NOT EXISTS(SELECT 1 FROM reservations WHERE trace=items.trace)",params![queue_id,id.to_string()],|r|r.get(0)).optional().map_err(native)?;
            let Some(number) = number else { return Ok(false); };
            if number <= previous { return Ok(false); }
            previous = number;
            tx.execute("INSERT INTO reservations(trace,owner) VALUES(?1,?2)",params![id.to_string(),owner.to_string()]).map_err(native)?;
        }
        tx.commit().map_err(native)?;
        Ok(true)
    }
    /// Confirm ownership and order without changing reservations or drain settings.
    pub fn check_reservations(&self, queue_id: &str, owner: TraceId, items: &[TraceId]) -> io::Result<bool> {
        self.require_queue(queue_id)?;
        let mut query=self.db.prepare("SELECT items.trace,items.state FROM reservations JOIN items ON items.trace=reservations.trace WHERE items.queue_id=?1 AND reservations.owner=?2 ORDER BY items.number").map_err(native)?;
        let rows=query.query_map(params![queue_id,owner.to_string()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).map_err(native)?;
        let mut index=0;
        for row in rows {
            let (trace,state)=row.map_err(native)?;
            if state!="pending"||items.get(index).is_none_or(|id|id.to_string()!=trace){return Ok(false);}
            index+=1;
        }
        Ok(index==items.len())
    }
    pub fn activate(&mut self, queue_id: &str, owner: TraceId, item: TraceId) -> io::Result<bool> {
        self.require_queue(queue_id)?;
        // Idempotent state change, not submission: explicit continuation may observe it.
        let n=self.db.execute("UPDATE reservations SET current=1 WHERE trace=?1 AND owner=?2 AND EXISTS(SELECT 1 FROM items WHERE queue_id=?3 AND trace=?1 AND state='pending') AND NOT EXISTS(SELECT 1 FROM reservations WHERE owner=?2 AND current=1 AND trace!=?1)",params![item.to_string(),owner.to_string(),queue_id]).map_err(native)?;
        Ok(n==1)
    }
    pub fn complete_reserved(&mut self, queue_id: &str, owner: TraceId, item: TraceId) -> io::Result<bool> {
        self.require_queue(queue_id)?;
        let tx=self.db.transaction().map_err(native)?;
        let acknowledged:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM completions WHERE queue_id=?1 AND owner=?2 AND trace=?3)",params![queue_id,owner.to_string(),item.to_string()],|r|r.get(0)).map_err(native)?;
        if acknowledged {return Ok(true);}
        let n=tx.execute("DELETE FROM items WHERE queue_id=?1 AND trace=?2 AND EXISTS(SELECT 1 FROM reservations WHERE trace=?2 AND owner=?3 AND current=1)",params![queue_id,item.to_string(),owner.to_string()]).map_err(native)?;
        if n==0 { return Ok(false); }
        tx.execute("INSERT INTO completions(queue_id,owner,trace) VALUES(?1,?2,?3)",params![queue_id,owner.to_string(),item.to_string()]).map_err(native)?;
        tx.execute("DELETE FROM reservations WHERE trace=?1",[item.to_string()]).map_err(native)?;
        Self::cleanup(&tx,queue_id)?;
        tx.commit().map_err(native)?;
        Ok(true)
    }
    pub fn release_reserved(&mut self, queue_id: &str, owner: TraceId) -> io::Result<bool> {
        self.require_queue(queue_id)?;
        let tx=self.db.transaction().map_err(native)?;
        let busy:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM reservations WHERE owner=?1 AND current=1)",[owner.to_string()],|r|r.get(0)).map_err(native)?;
        if busy { return Ok(false); }
        tx.execute("DELETE FROM reservations WHERE owner=?1 AND trace IN(SELECT trace FROM items WHERE queue_id=?2)",params![owner.to_string(),queue_id]).map_err(native)?;
        tx.execute("DELETE FROM completions WHERE queue_id=?1 AND owner=?2",params![queue_id,owner.to_string()]).map_err(native)?;
        tx.commit().map_err(native)?;
        Ok(true)
    }
    pub fn take(&mut self, queue_id: &str) -> io::Result<Option<(TraceId, QueuedSubmission)>> {
        self.require_queue(queue_id)?;
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(native)?;
        let busy: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM items WHERE queue_id=?1 AND state='in_flight')",
                [queue_id],
                |r| r.get(0),
            )
            .map_err(native)?;
        if busy {
            return Err(io::Error::other("unresolved in-flight item"));
        }
        let row:Option<(String,String)>=tx.query_row("SELECT trace,package FROM items WHERE queue_id=?1 AND state='pending' AND NOT EXISTS(SELECT 1 FROM reservations WHERE trace=items.trace) ORDER BY number LIMIT 1",[queue_id],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(native)?;
        let result = if let Some((id, package)) = row {
            let trace = id.parse().map_err(native)?;
            let submission: QueuedSubmission = serde_json::from_str(&package).map_err(native)?;
            submission.validate(trace).map_err(native)?;
            tx.execute("UPDATE items SET state='in_flight' WHERE trace=?1", [id])
                .map_err(native)?;
            Some((trace, submission))
        } else {
            None
        };
        tx.commit().map_err(native)?;
        Ok(result)
    }
    pub fn read(
        &self,
        queue_id: &str,
        trace: TraceId,
        offset: usize,
        max_bytes: usize,
    ) -> io::Result<Option<(usize, Vec<u8>, bool)>> {
        self.require_queue(queue_id)?;
        if offset > mrc_discovery_protocol::interfaces::host::MAX_REQUEST
            || !(1..=65536).contains(&max_bytes)
        {
            return Err(io::Error::other("invalid queue byte bound"));
        }
        self.db.query_row("SELECT length(CAST(package AS BLOB)),substr(CAST(package AS BLOB),?3,?4),state='in_flight' FROM items WHERE queue_id=?1 AND trace=?2",params![queue_id,trace.to_string(),offset as i64+1,max_bytes as i64],|r|Ok((r.get::<_,i64>(0)? as usize,r.get(1)?,r.get(2)?))).optional().map_err(native)
    }
    fn cleanup(tx: &mrc_reporting::sqlite::Transaction<'_>, queue_id: &str) -> io::Result<()> {
        let live: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM items WHERE queue_id=?1 AND state!='deleted')",
                [queue_id],
                |r| r.get(0),
            )
            .map_err(native)?;
        if !live {
            tx.execute("DELETE FROM reservations WHERE trace IN(SELECT trace FROM items WHERE queue_id=?1)", [queue_id]).map_err(native)?;
            tx.execute("DELETE FROM items WHERE queue_id=?1", [queue_id])
                .map_err(native)?;
            tx.execute("UPDATE counters SET next=1 WHERE queue_id=?1", [queue_id])
                .map_err(native)?;
        }
        Ok(())
    }
    pub fn settled(&mut self, trace: TraceId) -> io::Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(native)?;
        let queue_id: Option<String> = tx
            .query_row(
                "SELECT queue_id FROM items WHERE trace=?1 AND state='in_flight' AND stop IS NULL",
                [trace.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(native)?;
        if let Some(queue_id) = queue_id {
            tx.execute("DELETE FROM items WHERE trace=?1", [trace.to_string()])
                .map_err(native)?;
            Self::cleanup(&tx, &queue_id)?;
        }
        tx.commit().map_err(native)
    }
    pub fn has_handoff(&self,queue_id:&str,trace:TraceId)->io::Result<bool>{
        self.unresolved(queue_id,trace).map(|package|package.is_some())
    }
    pub fn unresolved(&self, queue_id: &str, trace: TraceId) -> io::Result<Option<QueuedSubmission>> {
        self.require_queue(queue_id)?;
        let p: Option<String> = self
            .db
            .query_row(
                "SELECT package FROM items WHERE queue_id=?1 AND trace=?2 AND state='in_flight'",
                params![queue_id, trace.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(native)?;
        p.map(|p| serde_json::from_str(&p).map_err(native))
            .transpose()
    }
    pub fn item(&self, queue_id: &str, number: i64) -> io::Result<Option<(TraceId, String)>> {
        self.require_queue(queue_id)?;
        let row: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT trace,state FROM items WHERE queue_id=?1 AND number=?2",
                params![queue_id, number],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(native)?;
        row.map(|(id, s)| Ok((id.parse().map_err(native)?, s)))
            .transpose()
    }
    pub fn interrupted(&mut self, trace: TraceId) -> io::Result<()> {
        self.db.execute("UPDATE items SET stop=coalesce(stop,'Execution interrupted; completion unconfirmed.') WHERE trace=?1 AND state='in_flight'",[trace.to_string()]).map_err(native)?;
        Ok(())
    }
    pub fn stop_requested(&mut self, trace: TraceId) -> io::Result<()> {
        self.db.execute("UPDATE items SET stop='Graceful stop requested through the activity mailbox.' WHERE trace=?1 AND state='in_flight'",[trace.to_string()]).map_err(native)?;
        Ok(())
    }
    pub fn original(&self, trace: TraceId) -> io::Result<(String, Option<String>)> {
        self.db
            .query_row(
                "SELECT original,stop FROM items WHERE trace=?1",
                [trace.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(native)
    }
    pub fn delete(&mut self, queue_id: &str, number: i64, restore: bool) -> io::Result<bool> {
        self.require_queue(queue_id)?;
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(native)?;
        let changed=tx.execute(if restore {"UPDATE items SET state='pending',stop=NULL WHERE queue_id=?1 AND number=?2 AND state='deleted'"}else{"UPDATE items SET state='deleted' WHERE queue_id=?1 AND number=?2 AND state='pending' AND NOT EXISTS(SELECT 1 FROM reservations WHERE trace=items.trace AND current=1)"},params![queue_id,number]).map_err(native)?;
        Self::cleanup(&tx, queue_id)?;
        tx.commit().map_err(native)?;
        Ok(changed == 1)
    }
    /// Compare the task identity and text, then replace an owner-prepared package.
    /// Editing preserves identity so outstanding reservations remain valid.
    pub fn replace(&mut self, queue_id:&str, number:i64, expected:TraceId, text:&str, submission:&QueuedSubmission)->io::Result<bool>{
        self.require_queue(queue_id)?;
        submission.validate(expected).map_err(native)?;
        if submission.queue_id!=queue_id{return Err(io::Error::other("replacement Queue mismatch"));}
        let package=serde_json::to_string(submission).map_err(native)?;
        let tx=self.db.transaction().map_err(native)?;
        let bytes:i64=tx.query_row("SELECT coalesce(sum(length(CAST(package AS BLOB))),0) FROM items WHERE trace!=?1",[expected.to_string()],|r|r.get(0)).map_err(native)?;
        if bytes+package.len() as i64>256*1024*1024{return Err(io::Error::other("submission queue capacity exceeded"));}
        let changed=tx.execute("UPDATE items SET package=?5,original=?6 WHERE queue_id=?1 AND number=?2 AND trace=?3 AND original=?4 AND state='pending' AND NOT EXISTS(SELECT 1 FROM reservations WHERE trace=items.trace AND current=1)",params![queue_id,number,expected.to_string(),text,package,submission.text]).map_err(native)?;
        tx.commit().map_err(native)?;Ok(changed==1)
    }
    /// The preparation owner supplies a new, restorable package after its
    /// acknowledgement activity settles. Queue never constructs continuation input.
    pub fn abandon(&mut self, previous:TraceId, submission:&QueuedSubmission)->io::Result<()> {
        self.require_queue(&submission.queue_id)?;
        let next=submission.trace().map_err(native)?;submission.validate(next).map_err(native)?;
        let tx=self.db.transaction().map_err(native)?;
        let changed=tx.execute("UPDATE items SET state='deleted',trace=?2,package=?3,original=?4 WHERE trace=?1 AND queue_id=?5 AND state='in_flight' AND NOT EXISTS(SELECT 1 FROM completions WHERE trace=?2)",params![previous.to_string(),next.to_string(),serde_json::to_string(submission).map_err(native)?,submission.text,submission.queue_id]).map_err(native)?;
        if changed!=1{return Err(io::Error::other("unresolved submission not found"));}
        Self::cleanup(&tx,&submission.queue_id)?;tx.commit().map_err(native)
    }
    pub fn resume(
        &mut self,
        previous: TraceId,
        next: TraceId,
        submission: &QueuedSubmission,
    ) -> io::Result<()> {
        self.require_queue(&submission.queue_id)?;
        submission.validate(next).map_err(native)?;
        let changed=self.db.execute("UPDATE items SET trace=?2,package=?3,state='pending',stop=NULL,original=?4 WHERE trace=?1 AND queue_id=?5 AND state='in_flight' AND NOT EXISTS(SELECT 1 FROM completions WHERE trace=?2)",params![previous.to_string(),next.to_string(),serde_json::to_string(submission).map_err(native)?,submission.text,submission.queue_id]).map_err(native)?;
        if changed != 1 {
            return Err(io::Error::other("unresolved submission not found"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod reservation_tests {
    use super::*;
    use serde_json::json;
    fn id(n:u8)->TraceId{format!("12345678-1234-4234-8234-123456789a{n:02x}").parse().unwrap()}
    fn package(trace:TraceId,queue_id:&str)->QueuedSubmission{
        serde_json::from_value(json!({"queue_id":queue_id,"text":"original","mailbox":false,"invocation":{"endpoint":{"command":"/bin/false","args":["invoke"]},"cwd":null,"payload":{"protocol":"mrc-component","version":1,"trace_id":trace,"operation":"run","input":{"prompt":"original"},"config":{}}}})).unwrap()
    }
    #[test]
    fn reserved_steps_are_inspectable_editable_and_never_drained_or_settled_by_host(){
        let path=std::env::temp_dir().join(format!("mrc-flow-queue-{}.sqlite",uuid::Uuid::new_v4()));
        let mut s=Store::open(&path).unwrap();let queue_id=s.create_queue().unwrap();let other=s.create_queue().unwrap();for n in 1..=3{s.append(id(n),&package(id(n),&queue_id)).unwrap();}
        assert!(s.reserve(&queue_id,id(9),&[id(1),id(2)]).unwrap());
        assert!(!s.reserve(&queue_id,id(8),&[id(2)]).unwrap());
        assert!(s.check_reservations(&queue_id,id(9),&[id(1),id(2)]).unwrap());
        assert!(!s.check_reservations(&queue_id,id(8),&[id(1),id(2)]).unwrap());
        assert!(!s.check_reservations(&other,id(9),&[id(1),id(2)]).unwrap());
        assert!(!s.check_reservations(&queue_id,id(9),&[id(2),id(1)]).unwrap());
        assert!(!s.check_reservations(&queue_id,id(9),&[id(1)]).unwrap());
        assert_eq!(s.snapshot(&queue_id).unwrap().items[0].state,"reserved");
        assert!(s.replace(&queue_id,2,id(2),"original",&{let mut p=package(id(2),&queue_id);p.text="updated step".into();p}).unwrap());
        assert_eq!(s.take(&queue_id).unwrap().unwrap().0,id(3));s.settled(id(3)).unwrap();
        assert!(s.activate(&queue_id,id(9),id(1)).unwrap());assert!(s.activate(&queue_id,id(9),id(1)).unwrap());
        assert!(!s.activate(&queue_id,id(9),id(2)).unwrap());
        assert!(s.check_reservations(&queue_id,id(9),&[id(1),id(2)]).unwrap());
        assert!(s.delete(&queue_id,2,false).unwrap());
        assert!(!s.check_reservations(&queue_id,id(9),&[id(1),id(2)]).unwrap());
        assert!(s.delete(&queue_id,2,true).unwrap());
        assert!(!s.replace(&queue_id,1,id(1),"original",&package(id(1),&queue_id)).unwrap());
        assert!(!s.delete(&queue_id,1,false).unwrap());assert!(!s.release_reserved(&queue_id,id(9)).unwrap());
        s.settled(id(1)).unwrap();assert!(s.read(&queue_id,id(1),0,65536).unwrap().is_some());
        assert!(!s.complete_reserved(&queue_id,id(8),id(1)).unwrap());
        assert!(s.complete_reserved(&queue_id,id(9),id(1)).unwrap());
        assert!(s.complete_reserved(&queue_id,id(9),id(1)).unwrap());
        assert!(!s.complete_reserved(&other,id(9),id(1)).unwrap());
        assert!(!s.complete_reserved(&queue_id,id(8),id(1)).unwrap());
        assert!(!s.complete_reserved(&queue_id,id(9),id(99)).unwrap());
        drop(s);let mut s=Store::open(&path).unwrap();assert!(s.take(&queue_id).unwrap().is_none());
        assert!(s.activate(&queue_id,id(9),id(2)).unwrap());assert!(s.complete_reserved(&queue_id,id(9),id(2)).unwrap());
        assert!(s.snapshot(&queue_id).unwrap().items.is_empty());
        // Keep completion receipts until the owner commits its progress, then
        // release them as well: Queue is outstanding work, not history.
        assert!(s.complete_reserved(&queue_id,id(9),id(2)).unwrap());
        assert!(s.release_reserved(&queue_id,id(9)).unwrap());
        assert!(!s.complete_reserved(&queue_id,id(9),id(2)).unwrap());
        let receipts:i64=s.db.query_row("SELECT count(*) FROM completions",[],|r|r.get(0)).unwrap();
        assert_eq!(receipts,0);
        s.append(id(4),&package(id(4),&queue_id)).unwrap();
        assert_eq!(s.snapshot(&queue_id).unwrap().items[0].position,1);
        drop(s);std::fs::remove_file(&path).unwrap();std::fs::remove_file(path.with_extension("queue-lock")).unwrap();
    }
    #[test]
    fn pages_keep_stable_numbers_across_removals_and_include_reserved_and_deleted() {
        let path = std::env::temp_dir().join(format!("mrc-queue-pages-{}.sqlite",uuid::Uuid::new_v4()));
        let mut s = Store::open(&path).unwrap();let queue_id=s.create_queue().unwrap();let other=s.create_queue().unwrap();
        for n in 1..=32 { s.append(id(n), &package(id(n),&queue_id)).unwrap(); }
        assert!(s.reserve(&queue_id,id(90),&[id(25)]).unwrap());
        assert!(s.delete(&queue_id,26,false).unwrap());
        let first = s.snapshot_page(&queue_id,0,16).unwrap();
        assert!(first.more);
        assert_eq!(first.items.last().unwrap().position,16);
        let (taken,_) = s.take(&queue_id).unwrap().unwrap();
        s.settled(taken).unwrap();
        let second = s.snapshot_page(&queue_id,16,16).unwrap();
        assert!(!second.more);
        assert_eq!(second.items.iter().map(|i|i.position).collect::<Vec<_>>(),(17..=32).collect::<Vec<_>>());
        assert_eq!(second.items[8].state,"reserved");
        assert_eq!(second.items[9].state,"deleted");
        let empty = s.snapshot_page(&queue_id,32,16).unwrap();
        assert!(empty.items.is_empty() && !empty.more);
        let other = s.snapshot_page(&other,0,16).unwrap();
        assert!(other.items.is_empty() && !other.more);
        assert!(s.snapshot_page(&queue_id,-1,16).is_err());
        assert!(s.snapshot_page(&queue_id,0,101).is_err());
        drop(s);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(path.with_extension("queue-lock")).unwrap();
    }
    #[test]
    fn explicit_empty_collections_survive_cleanup_and_restart_and_unknown_is_rejected(){
        let path=std::env::temp_dir().join(format!("mrc-queue-life-{}.sqlite",uuid::Uuid::new_v4()));
        let mut s=Store::open(&path).unwrap();let queue_id=s.create_queue().unwrap();
        assert_eq!(uuid::Uuid::parse_str(&queue_id).unwrap().get_version_num(),4);
        let missing=uuid::Uuid::new_v4().to_string();let p=package(id(1),&missing);
        assert_eq!(s.append(id(1),&p).unwrap_err().kind(),io::ErrorKind::NotFound);
        assert!(s.snapshot(&missing).is_err());assert!(s.read(&missing,id(1),0,10).is_err());
        assert!(s.take(&missing).is_err());assert!(s.reserve(&missing,id(9),&[id(1)]).is_err());
        assert!(s.check_reservations(&missing,id(9),&[id(1)]).is_err());
        assert!(s.activate(&missing,id(9),id(1)).is_err());assert!(s.complete_reserved(&missing,id(9),id(1)).is_err());
        assert!(s.release_reserved(&missing,id(9)).is_err());assert!(s.contains_origin(&missing,id(1)).is_err());
        assert!(s.delete(&missing,1,false).is_err());assert!(s.item(&missing,1).is_err());
        assert!(s.replace(&missing,1,id(1),"original",&p).is_err());
        assert!(s.unresolved(&missing,id(1)).is_err());assert!(s.abandon(id(1),&p).is_err());assert!(s.resume(id(1),id(2),&p).is_err());
        drop(s);let mut s=Store::open(&path).unwrap();assert_eq!(s.snapshot(&queue_id).unwrap().count,0);
        s.append(id(1),&package(id(1),&queue_id)).unwrap();s.take(&queue_id).unwrap();s.settled(id(1)).unwrap();
        drop(s);let mut s=Store::open(&path).unwrap();assert!(s.snapshot(&queue_id).unwrap().items.is_empty());
        s.append(id(2),&package(id(2),&queue_id)).unwrap();assert_eq!(s.snapshot(&queue_id).unwrap().items[0].position,1);
        drop(s);std::fs::remove_file(&path).unwrap();std::fs::remove_file(path.with_extension("queue-lock")).unwrap();
    }
    #[test]
    fn previous_database_version_is_rejected_without_migration(){
        let path=std::env::temp_dir().join(format!("mrc-queue-old-{}.sqlite",uuid::Uuid::new_v4()));
        let s=Store::open(&path).unwrap();s.db.execute_batch("PRAGMA user_version=7").unwrap();drop(s);
        assert!(Store::open(&path).is_err());
        let db=Connection::open_with_flags(&path,rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();assert_eq!(db.query_row("PRAGMA user_version",[],|r|r.get::<_,i64>(0)).unwrap(),7);drop(db);
        std::fs::remove_file(&path).unwrap();std::fs::remove_file(path.with_extension("queue-lock")).unwrap();
    }
    #[test]
    fn reservations_validate_order_and_roll_back_all_on_conflict(){
        let path=std::env::temp_dir().join(format!("mrc-flow-order-{}.sqlite",uuid::Uuid::new_v4()));let mut s=Store::open(&path).unwrap();let queue_id=s.create_queue().unwrap();
        for n in 1..=2{s.append(id(n),&package(id(n),&queue_id)).unwrap();}
        assert!(!s.reserve(&queue_id,id(9),&[id(2),id(1)]).unwrap());
        assert!(s.snapshot(&queue_id).unwrap().items.iter().all(|i|i.state=="pending"));
        drop(s);std::fs::remove_file(&path).unwrap();std::fs::remove_file(path.with_extension("queue-lock")).unwrap();
    }
}
