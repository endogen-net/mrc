//! Daemon-owned current-format entry storage. No execution state is persisted.
use crate::native;
use mrc_wire_automation::cron::*;
use protocol::validation::Validate;
use mrc_reporting::sqlite::{Connection,OptionalExtension};
use rusqlite::params;
use std::{io, path::Path, fs::{File,OpenOptions}, os::{fd::AsRawFd,unix::fs::{OpenOptionsExt,MetadataExt}}};
pub struct Store { db:Connection, _lock:File }
pub(crate) fn lock(path:&Path)->io::Result<File> {
    let file=OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
    let metadata=file.metadata()?;
    if !metadata.is_file() || metadata.nlink()!=1 || metadata.mode()&0o077!=0{return Err(io::Error::other("requires private regular lock file"));}
    if unsafe{libc::flock(file.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)}!=0 { return Err(io::Error::last_os_error()); }
    Ok(file)
}
impl Store {
    pub fn open(path:&Path)->io::Result<Self> {
        if !path.is_absolute(){return Err(io::Error::other("cron database must be absolute"));}
        let lock=lock(&path.with_extension("cron-lock"))?;
        let created=match OpenOptions::new().write(true).create_new(true).mode(0o600).open(path){Ok(_)=>true,Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>false,Err(e)=>return Err(e)};
        let metadata=std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.nlink()!=1 || metadata.mode()&0o077!=0 { return Err(io::Error::other("cron requires a private regular database file")); }
        let db=Connection::open_with_flags(path,rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(native)?;
        let db=db.with_owner(mrc_reporting::Reporter::new("mrc-crond",env!("CARGO_PKG_VERSION")).context(None,None,Some("storage".into())));
        db.busy_timeout(std::time::Duration::from_millis(50)).map_err(native)?;
        db.execute_batch("PRAGMA synchronous=FULL;").map_err(native)?;
        if created {db.execute_batch("BEGIN IMMEDIATE; PRAGMA application_id=1297236811; PRAGMA user_version=2; CREATE TABLE entries(id TEXT PRIMARY KEY,spec TEXT NOT NULL,actor_id TEXT NOT NULL); COMMIT;").map_err(native)?;}
        let app:i64=db.query_row("PRAGMA application_id",[],|r|r.get(0)).map_err(native)?;
        let version:i64=db.query_row("PRAGMA user_version",[],|r|r.get(0)).map_err(native)?;
        if app!=1297236811 || version!=2{return Err(io::Error::other("unsupported cron database; no automatic migration"));}
        Ok(Self{db,_lock:lock})
    }
    pub fn all(&self)->io::Result<Vec<Entry>> {
        let mut query=self.db.prepare("SELECT id,spec,actor_id FROM entries ORDER BY id").map_err(native)?;
        let rows=query.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).map_err(native)?;
        let mut entries=Vec::new();
        for row in rows {let(id,spec,actor_id)=row.map_err(native)?;let entry=Entry{id:id.parse().map_err(native)?,actor_id,spec:serde_json::from_str(&spec).map_err(native)?};entry.validate().map_err(native)?;entries.push(entry);}
        Ok(entries)
    }
    pub fn get(&self,id:protocol::TraceId)->io::Result<Option<Entry>> {
        let text:Option<(String,String)>=self.db.query_row("SELECT spec,actor_id FROM entries WHERE id=?1",[id.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(native)?;
        text.map(|(text,actor_id)|{let entry=Entry{id,actor_id,spec:serde_json::from_str(&text).map_err(native)?};entry.validate().map_err(native)?;Ok(entry)}).transpose()
    }
    fn capacity(&self,entry:&Entry,adding:bool)->io::Result<()> {
        // Physical storage bounds, not scheduling/backlog policy.
        let(count,bytes):(i64,i64)=self.db.query_row("SELECT count(*),coalesce(sum(length(CAST(spec AS BLOB))),0) FROM entries WHERE id!=?1",[entry.id.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).map_err(native)?;
        let size=serde_json::to_vec(&entry.spec).map_err(native)?.len() as i64;
        if adding && count>=1024 || bytes+size>64*1024*1024{return Err(io::Error::other("cron entry storage capacity exceeded"));}Ok(())
    }
    pub fn insert(&self,entry:&Entry)->io::Result<()> {
        self.capacity(entry,true)?;
        self.db.execute("INSERT INTO entries VALUES(?1,?2,?3)",params![entry.id.to_string(),serde_json::to_string(&entry.spec).map_err(native)?,entry.actor_id]).map_err(native)?;Ok(())
    }
    pub fn update(&self,entry:&Entry)->io::Result<bool> {
        self.capacity(entry,false)?;
        Ok(self.db.execute("UPDATE entries SET spec=?2 WHERE id=?1",params![entry.id.to_string(),serde_json::to_string(&entry.spec).map_err(native)?]).map_err(native)?==1)
    }
    pub fn delete(&self,id:protocol::TraceId)->io::Result<bool> {
        Ok(self.db.execute("DELETE FROM entries WHERE id=?1",params![id.to_string()]).map_err(native)?==1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry()->Entry {
        serde_json::from_value(serde_json::json!({"id":crate::fresh(),"actor_id":"original-model","spec":{"queue_id":"queue","submission":{"runtime":"test","prompt":"work"},"schedule":{"type":"interval","seconds":60},"enabled":true,"skip_if_queued":true}})).unwrap()
    }
    #[test]
    fn persistence_crud_stable_identity_and_exclusive_owner(){
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("cron.sqlite");
        let store=Store::open(&path).unwrap();let mut e=entry();store.insert(&e).unwrap();
        assert!(Store::open(&path).is_err());assert!(store.get(crate::fresh()).unwrap().is_none());
        e.spec.submission.prompt="updated".into();e.spec.queue_id="other-queue".into();assert!(store.update(&e).unwrap());drop(store);
        let store=Store::open(&path).unwrap();let saved=store.get(e.id).unwrap().unwrap();
        assert_eq!(saved.id,e.id);assert_eq!(saved.actor_id,"original-model");assert_eq!(saved.spec.queue_id,"other-queue");assert_eq!(saved.spec.submission.prompt,"updated");
        assert!(store.delete(e.id).unwrap());assert!(store.all().unwrap().is_empty());
    }
    #[test]
    fn incompatible_database_is_rejected_without_migration(){
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("cron.sqlite");
        drop(Store::open(&path).unwrap());let db=rusqlite::Connection::open(&path).unwrap();db.execute_batch("PRAGMA user_version=1;").unwrap();drop(db);
        assert!(Store::open(&path).is_err());let db=rusqlite::Connection::open(&path).unwrap();assert_eq!(db.query_row::<i64,_,_>("PRAGMA user_version",[],|r|r.get(0)).unwrap(),1);
    }
}
