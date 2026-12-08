//! Short transactions serialize commands and worker updates; no shared Queue SQL.
use super::*;
use mrc_reporting::sqlite::{Connection,OptionalExtension};
use rusqlite::params;
use std::os::unix::fs::{OpenOptionsExt,MetadataExt};
pub(super) struct Store {db:Connection}
#[derive(Debug)]
pub(super) struct IncompatibleStore { application_id:i64, version:i64 }
impl std::fmt::Display for IncompatibleStore {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        write!(f,"unsupported Flow store: application_id={}, format={}; expected application_id=1297236806, format=4; no automatic migration",self.application_id,self.version)
    }
}
impl std::error::Error for IncompatibleStore {}
pub(super) fn incompatible(error:&io::Error)->bool {
    error.get_ref().is_some_and(|e|e.is::<IncompatibleStore>())
}
impl Store {
    pub fn open(path:&str)->io::Result<Self>{Self::connect(path,false)}
    pub fn create(path:&str)->io::Result<Self>{Self::connect(path,true)}
    fn connect(path:&str,allow_create:bool)->io::Result<Self>{
        let created=if !allow_create {false} else {match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path){Ok(_)=>true,Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>false,Err(e)=>return Err(e)}};
        let m=std::fs::symlink_metadata(path)?;
        if !m.is_file()||m.nlink()!=1||m.mode()&0o077!=0{return Err(io::Error::other("Flow requires a private regular database"));}
        let db=Connection::open_with_flags(path,rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(native)?;
        let db=db.with_owner(mrc_reporting::Reporter::new("mrc-flow",env!("CARGO_PKG_VERSION")).context(None,None,Some("storage".into())));
        db.busy_timeout(std::time::Duration::from_secs(2)).map_err(native)?;
        db.execute_batch("PRAGMA synchronous=FULL;").map_err(native)?;
        if created{db.execute_batch("BEGIN IMMEDIATE; PRAGMA application_id=1297236806; PRAGMA user_version=4; CREATE TABLE plans(id TEXT PRIMARY KEY,queue_id TEXT NOT NULL,body TEXT NOT NULL); COMMIT;").map_err(native)?;}
        let (app,version):(i64,i64)=(db.query_row("PRAGMA application_id",[],|r|r.get(0)).map_err(native)?,db.query_row("PRAGMA user_version",[],|r|r.get(0)).map_err(native)?);
        if app!=1297236806||version!=4{return Err(io::Error::new(io::ErrorKind::InvalidData,IncompatibleStore{application_id:app,version}));}
        Ok(Self{db})
    }
    pub fn insert(&mut self,p:&Plan)->io::Result<()>{
        p.validate_storage(p.id)?;
        if serde_json::to_vec(p).map_err(native)?.len()>4*1024*1024{return Err(io::Error::other("Flow state limit exceeded"));}
        let tx=self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(native)?;
        let count:i64=tx.query_row("SELECT count(*) FROM plans",[],|r|r.get(0)).map_err(native)?;
        if count>=1024{return Err(io::Error::other("Flow definition capacity reached"));}
        tx.execute("INSERT INTO plans VALUES(?1,?2,?3)",params![p.id.to_string(),p.queue_id,serde_json::to_string(p).map_err(native)?]).map_err(native)?;
        tx.commit().map_err(native)
    }
    pub fn get(&self,id:TraceId)->io::Result<Plan>{
        let row:Option<(String,String)>=self.db.query_row("SELECT queue_id,body FROM plans WHERE id=?1",params![id.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(native)?;
        let (queue,body)=row.ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"Flow not found"))?;
        stored_plan(&queue,id,&body)
    }
    /// Read-modify-write one plan without overwriting concurrent pause requests.
    pub fn update(&mut self,id:TraceId,f:impl FnOnce(&mut Plan)->io::Result<()>)->io::Result<Plan>{
        let tx=self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(native)?;
        let (queue,body):(String,String)=tx.query_row("SELECT queue_id,body FROM plans WHERE id=?1",params![id.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).map_err(native)?;
        let mut p=stored_plan(&queue,id,&body)?;let session=p.session_id.clone();
        f(&mut p)?;
        p.validate_storage(id)?;
        if p.queue_id!=queue||p.session_id!=session{return Err(io::Error::other("Flow Queue/Session identity changed"));}
        let body=serde_json::to_string(&p).map_err(native)?;
        if body.len()>4*1024*1024{return Err(io::Error::other("Flow state limit exceeded"));}
        tx.execute("UPDATE plans SET body=?2 WHERE id=?1",params![id.to_string(),body]).map_err(native)?;
        tx.commit().map_err(native)?;Ok(p)
    }
    /// Successful plans are work records, not a second interaction archive.
    pub fn remove_completed(&mut self,id:TraceId)->io::Result<()>{
        let tx=self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(native)?;
        let (queue,body):(String,String)=tx.query_row("SELECT queue_id,body FROM plans WHERE id=?1",params![id.to_string()],|r|Ok((r.get(0)?,r.get(1)?))).map_err(native)?;
        let p=stored_plan(&queue,id,&body)?;
        if p.phase!=Phase::Completed||p.job.is_some()||p.blocked.is_some(){return Err(io::Error::other("only successfully completed Flow work can be cleared"));}
        tx.execute("DELETE FROM plans WHERE id=?1",params![id.to_string()]).map_err(native)?;
        tx.commit().map_err(native)
    }
    pub fn list(&self,input:&ListInput)->io::Result<serde_json::Value>{
        let mut q=self.db.prepare("SELECT id,queue_id,body FROM plans WHERE (?1 IS NULL OR queue_id=?1) AND id>?2 ORDER BY id LIMIT 17").map_err(native)?;
        let rows=q.query_map(params![input.queue_id,input.after_id.map(|i|i.to_string()).unwrap_or_default()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).map_err(native)?;
        let mut entries=Vec::new();let mut size=128;let mut more=false;
        for row in rows {
            let (id,queue,body)=row.map_err(native)?;
            let p=stored_plan(&queue,id.parse().map_err(native)?,&body)?;
            let value=serde_json::json!(Status::from(&p));
            let bytes=serde_json::to_vec(&value).map_err(native)?.len()+1;
            if entries.len()==16||size+bytes>8*1024*1024{more=true;break;}
            size+=bytes;entries.push(value);
        }
        Ok(serde_json::json!({"next_after":if more{entries.last().map(|p|p["id"].clone())}else{None},"plans":entries}))
    }
}

fn stored_plan(queue:&str,id:TraceId,body:&str)->io::Result<Plan>{
    let p:Plan=serde_json::from_str(body).map_err(native)?;
    p.validate_storage(id)?;
    if p.queue_id!=queue{return Err(io::Error::other("Flow Queue storage identity mismatch"));}
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maximum_escaped_plan_fits_and_list_checks_storage_identity(){
        let path=std::env::temp_dir().join(format!("mrc-flow-max-{}.sqlite",fresh()));
        let mut store=Store::create(path.to_str().unwrap()).unwrap();
        let mut p=Plan::new(fresh(),PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:(0..128).map(|_|Step{item_id:fresh()}).collect()});
        let h=Handoff{trace:fresh(),preparation:Preparation{outcome:PreparationOutcome::Ready,material:"\u{0001}".repeat(4096)}};
        p.finished=p.steps.iter().map(|step|Finished{item_id:step.item_id,implementation:fresh(),preparation:h.clone()}).collect();
        p.index=128;p.phase=Phase::Completed;
        for _ in 0..16 {p.recovered_attempts.push(RecoveredAttempt{worker:fresh(),index:0,phase:Phase::Prepare,blocked:Some("\u{0001}".repeat(1024)),job:Some(Job{trace:fresh(),invocation_id:None}),last_implementation:None,preparation:Some(h.clone()),report_refs:(0..16).map(|_|fresh().to_string()).collect()});}
        p.validate_storage(p.id).unwrap();
        assert!(serde_json::to_vec(&p).unwrap().len()<4*1024*1024);
        store.insert(&p).unwrap();
        let page=store.list(&ListInput{queue_id:Some("queue".into()),after_id:None}).unwrap();assert_eq!(page["plans"].as_array().unwrap().len(),1);
        store.db.execute("UPDATE plans SET id=?1",[fresh().to_string()]).unwrap();
        assert!(store.list(&ListInput{queue_id:Some("queue".into()),after_id:None}).is_err());
        drop(store);std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn cleanup_preserves_unresolved_work_and_is_scoped_to_completed_plan(){
        let path=std::env::temp_dir().join(format!("mrc-flow-cleanup-{}.sqlite",fresh()));
        let mut store=Store::create(path.to_str().unwrap()).unwrap();
        let mut p=Plan::new(fresh(),PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:vec![Step{item_id:fresh()}]});
        store.insert(&p).unwrap();
        assert!(store.remove_completed(p.id).is_err());
        assert!(store.get(p.id).is_ok());
        let other=Plan::new(fresh(),PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:vec![Step{item_id:fresh()}]});store.insert(&other).unwrap();
        p.finished.push(Finished{item_id:p.steps[0].item_id,implementation:fresh(),preparation:Handoff{trace:fresh(),preparation:Preparation{outcome:PreparationOutcome::Ready,material:"references".into()}}});
        p.index=1;p.phase=Phase::Completed;
        let id=p.id;
        store.update(id,|saved|{*saved=p;Ok(())}).unwrap();
        assert!(store.remove_completed(fresh()).is_err());
        store.remove_completed(id).unwrap();
        assert_eq!(store.get(id).err().unwrap().kind(),io::ErrorKind::NotFound);
        assert!(store.get(other.id).is_ok());
        drop(store);std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn flow_id_is_independent_and_queue_filter_is_optional(){
        let path=std::env::temp_dir().join(format!("mrc-flow-filter-{}.sqlite",fresh()));
        let mut store=Store::create(path.to_str().unwrap()).unwrap();
        let p=Plan::new(fresh(),PlanInput{queue_id:"queue-one".into(),session_id:"session-other".into(),steps:vec![Step{item_id:fresh()}]});
        let q=Plan::new(fresh(),PlanInput{queue_id:"queue-two".into(),session_id:p.session_id.clone(),steps:vec![Step{item_id:fresh()}]});
        store.insert(&p).unwrap();store.insert(&q).unwrap();
        assert_eq!(store.get(p.id).unwrap().session_id,"session-other");
        assert_eq!(store.get(q.id).unwrap().queue_id,"queue-two");
        let page=store.list(&ListInput{queue_id:None,after_id:None}).unwrap();assert_eq!(page["plans"].as_array().unwrap().len(),2);
        let page=store.list(&ListInput{queue_id:Some("queue-one".into()),after_id:None}).unwrap();
        assert_eq!(page["plans"].as_array().unwrap().len(),1);assert_eq!(page["plans"][0]["id"],p.id.to_string());
        assert!(store.list(&ListInput{queue_id:Some("missing".into()),after_id:None}).unwrap()["plans"].as_array().unwrap().is_empty());
        assert!(store.update(p.id,|p|{p.queue_id="changed".into();Ok(())}).is_err());
        assert!(store.update(p.id,|p|{p.session_id="changed".into();Ok(())}).is_err());
        store.db.execute("UPDATE plans SET queue_id='corrupt' WHERE id=?1",[p.id.to_string()]).unwrap();
        assert!(store.get(p.id).is_err());assert!(store.list(&ListInput{queue_id:None,after_id:None}).is_err());
        drop(store);std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn old_store_is_rejected_without_migration(){
        let path=std::env::temp_dir().join(format!("mrc-flow-old-{}.sqlite",fresh()));
        let store=Store::create(path.to_str().unwrap()).unwrap();
        store.db.execute_batch("PRAGMA user_version=3;").unwrap();drop(store);
        assert!(Store::open(path.to_str().unwrap()).is_err());
        let db=rusqlite::Connection::open(&path).unwrap();
        assert_eq!(db.query_row("PRAGMA user_version",[],|r|r.get::<_,i64>(0)).unwrap(),3);
        drop(db);std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn reads_do_not_create_storage_and_invalid_progress_rolls_back(){
        let path=std::env::temp_dir().join(format!("mrc-flow-store-{}.sqlite",fresh()));let path=path.to_str().unwrap();
        assert!(Store::open(path).is_err());assert!(!std::path::Path::new(path).exists());
        let mut store=Store::create(path).unwrap();
        let id=fresh();let p=Plan::new(id,PlanInput{queue_id:"queue".into(),session_id:"session".into(),steps:vec![Step{item_id:fresh()}]});store.insert(&p).unwrap();
        assert!(store.update(id,|p|{p.phase=Phase::Implement;Ok(())}).is_err());
        assert_eq!(store.get(id).unwrap().phase,Phase::Prepare);
        store.update(id,|p|{p.paused=false;Ok(())}).unwrap();
        store.update(id,|p|{p.paused=true;Ok(())}).unwrap();
        assert!(store.get(id).unwrap().paused);
        drop(store);std::fs::remove_file(path).unwrap();
    }
}
