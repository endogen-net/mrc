use rusqlite::params;
use mrc_reporting::sqlite::{Connection,OptionalExtension};
use protocol::{error_store::*,report::{self,Frame},validation::Validate};
use serde_json::{Value,json};
use base64::{Engine,engine::general_purpose::STANDARD};
use sha2::{Sha256,Digest};
use std::{io,path::Path,os::unix::fs::{MetadataExt,PermissionsExt}};
pub type Result<T>=std::result::Result<T,Box<dyn std::error::Error+Send+Sync>>;
fn fail(message:&str)->Box<dyn std::error::Error+Send+Sync>{io::Error::other(message).into()}
#[derive(Debug)]
pub struct TransactionFailure {
 pub phase:&'static str,pub primary:Box<dyn std::error::Error+Send+Sync>,
 pub rollback:Option<mrc_reporting::sqlite::Failure>,pub rollback_confirmed:bool,
}
impl std::fmt::Display for TransactionFailure {fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{write!(f,"{}: {}",self.phase,self.primary)?;if let Some(e)=&self.rollback{write!(f,"; rollback failed: {e}")?;}Ok(())}}
impl std::error::Error for TransactionFailure {fn source(&self)->Option<&(dyn std::error::Error+'static)>{Some(self.primary.as_ref())}}
pub struct Store {db:Connection,capacity:Option<u64>}
pub(crate) fn private(path:&Path,directory:bool)->Result<()>{
 let m=std::fs::symlink_metadata(path)?;
 if m.file_type().is_symlink()||m.uid()!=unsafe{libc::geteuid()}||(if directory{!m.is_dir()}else{!m.is_file()})||m.permissions().mode()&0o077!=0{return Err(fail("unsafe storage path ownership, type, or permissions"));}Ok(())
}
impl Store {
 pub fn close(self)->Result<()>{self.db.close().map_err(|(db,error)|{drop(db);Box::new(error)as Box<dyn std::error::Error+Send+Sync>})}
 pub fn open(directory:&Path,capacity:Option<u64>)->Result<Self>{
  if !directory.is_absolute(){return Err(fail("absolute store directory required"));}
  // Only the explicitly selected directory is created; ancestors must exist.
  match std::fs::symlink_metadata(directory){Ok(_)=>private(directory,true)?,Err(e) if e.kind()==io::ErrorKind::NotFound=>{use std::os::unix::fs::DirBuilderExt;std::fs::DirBuilder::new().mode(0o700).create(directory)?;},Err(e)=>return Err(e.into())}
  let path=directory.join("errors.sqlite");
  if path.exists(){private(&path,false)?;}else{use std::os::unix::fs::OpenOptionsExt;std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;}
  // SQLite companion files are also owned; refuse unsafe pre-existing paths.
  for suffix in ["errors.sqlite-wal","errors.sqlite-shm"]{let p=directory.join(suffix);if std::fs::symlink_metadata(&p).is_ok(){private(&p,false)?;}}
  Self::connection(Connection::open_with_flags(path,rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE|rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX|rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW)?,capacity,true)
 }
 pub fn memory()->Result<Self>{Self::connection(Connection::open_in_memory()?,None,false)}
 fn connection(db:Connection,capacity:Option<u64>,disk:bool)->Result<Self>{
  if disk{let mode:String=db.query_row("PRAGMA journal_mode=WAL",[],|r|r.get(0))?;if mode!="wal"{return Err(fail("WAL was not selected"));}}
  db.execute_batch("PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
  let full:i64=db.query_row("PRAGMA synchronous",[],|r|r.get(0))?;if full!=2{return Err(fail("FULL synchronization was not selected"));}
  db.execute_batch("CREATE TABLE IF NOT EXISTS schema_version(version INTEGER NOT NULL);INSERT INTO schema_version SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM schema_version);
  CREATE TABLE IF NOT EXISTS observations(id TEXT PRIMARY KEY,descriptor TEXT NOT NULL,durable INTEGER NOT NULL DEFAULT 0,pending BLOB NOT NULL DEFAULT X'',line_start INTEGER NOT NULL DEFAULT 0,oversized INTEGER NOT NULL DEFAULT 0,settlement TEXT);
  CREATE TABLE IF NOT EXISTS chunks(obs TEXT NOT NULL REFERENCES observations(id),start INTEGER NOT NULL,bytes BLOB NOT NULL,PRIMARY KEY(obs,start));
  CREATE TABLE IF NOT EXISTS reports(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL,obs TEXT NOT NULL,start INTEGER NOT NULL,length INTEGER NOT NULL,trace TEXT,instance TEXT NOT NULL,request TEXT,level TEXT NOT NULL,code TEXT NOT NULL,timestamp INTEGER NOT NULL,conflict INTEGER NOT NULL DEFAULT 0);
  CREATE INDEX IF NOT EXISTS report_identity ON reports(id);CREATE INDEX IF NOT EXISTS report_trace ON reports(trace,seq);
  CREATE TABLE IF NOT EXISTS frames(obs TEXT NOT NULL,start INTEGER NOT NULL,length INTEGER NOT NULL,report_seq INTEGER NOT NULL,name TEXT NOT NULL,eoffset INTEGER NOT NULL,elen INTEGER NOT NULL,PRIMARY KEY(obs,start));
  CREATE TABLE IF NOT EXISTS attachments(report_seq INTEGER NOT NULL,name TEXT NOT NULL,received INTEGER NOT NULL DEFAULT 0,valid INTEGER NOT NULL DEFAULT 1,end_frame TEXT,PRIMARY KEY(report_seq,name));
  CREATE TABLE IF NOT EXISTS defects(seq INTEGER PRIMARY KEY AUTOINCREMENT,obs TEXT NOT NULL,start INTEGER NOT NULL,code TEXT NOT NULL);")?;
  let version:i64=db.query_row("SELECT version FROM schema_version",[],|r|r.get(0))?;if version!=1{return Err(fail("unsupported database schema"));}
  Ok(Self{db,capacity})
 }
 pub fn execute(&mut self,request:&Request)->Result<Value>{
  request.validate()?;
  match &request.operation{
   Operation::Ping(_)=>Ok(serde_json::to_value(Pong{ready:true})?),
   Operation::Append(a)=>self.append(a.clone()),
   Operation::Settle(s)=>self.settle(s.clone()),
   Operation::List(l)=>self.list(l.clone()),
   Operation::Get(g)=>self.get(&g.report_id),
   Operation::GetObservation(g)=>self.observation(g.clone()),
   Operation::ReadRaw(q)=>{let bytes=self.raw(&q.observation_id,q.offset,q.length)?;Ok(serde_json::to_value(RawResult{observation_id:q.observation_id.clone(),offset:q.offset,data_base64:STANDARD.encode(&bytes),next_offset:q.offset+bytes.len()as u64})?)},
   Operation::ReadEvidence(q)=>{let seq=self.report_seq(&q.report_id)?;let bytes=self.evidence(seq,&q.attachment,q.offset,q.length)?;Ok(serde_json::to_value(EvidenceResult{report_id:q.report_id.clone(),attachment:q.attachment.clone(),offset:q.offset,data_base64:STANDARD.encode(&bytes),next_offset:q.offset+bytes.len()as u64})?)},
  }
 }
 fn append(&mut self,a:Append)->Result<Value>{
  let bytes=STANDARD.decode(&a.data_base64)?;
  let existing:Option<(String,u64)>=self.db.query_row("SELECT descriptor,durable FROM observations WHERE id=?",[&a.observation_id],|r|Ok((r.get(0)?,unsigned(r,1)?))).optional()?;
  let durable=if let Some((descriptor,durable))=existing{
   if a.descriptor.as_ref().is_some_and(|d|serde_json::to_string(d).expect("descriptor")!=descriptor){return Err(fail("descriptor_conflict"));}
   if a.offset<durable{
    if a.offset+bytes.len()as u64>durable||self.raw(&a.observation_id,a.offset,bytes.len())?!=bytes{return Err(fail("append_conflict"));}
    return Ok(json!({"observation_id":a.observation_id,"durable_through":durable}));
   }durable
  }else{if a.offset!=0||a.descriptor.is_none(){return Err(fail("initial_descriptor_required"));}0};
  if a.offset!=durable{return Err(fail("append_gap"));}
  if let Some(cap)=self.capacity{let used:u64=self.db.query_row("SELECT COALESCE(SUM(length(bytes)),0) FROM chunks",[],|r|unsigned(r,0))?;if used.checked_add(bytes.len()as u64).is_none_or(|n|n>cap){return Err(fail("capacity_exceeded"));}}
  self.db.execute_batch("BEGIN IMMEDIATE")?;
  let result=(||{
   if let Some(d)=a.descriptor{self.db.execute("INSERT OR IGNORE INTO observations(id,descriptor) VALUES(?,?)",params![a.observation_id,serde_json::to_string(&d)?])?;}
   let settled:Option<String>=self.db.query_row("SELECT settlement FROM observations WHERE id=?",[&a.observation_id],|r|r.get(0))?;
   if settled.is_some(){return Err(fail("observation_already_settled"));}
   self.db.execute("INSERT INTO chunks(obs,start,bytes) VALUES(?,?,?)",params![a.observation_id,i64::try_from(a.offset)?,bytes])?;
   self.index_bytes(&a.observation_id,&bytes)?;
   let through=a.offset+bytes.len()as u64;
   self.db.execute("UPDATE observations SET durable=? WHERE id=?",params![i64::try_from(through)?,a.observation_id])?;
   Ok(json!({"observation_id":a.observation_id,"durable_through":through}))
  })();
  self.finish_transaction(result)
 }
 fn finish_transaction<T>(&self,result:Result<T>)->Result<T>{
  let (phase,primary)=match result {
   Ok(value)=>match self.db.execute_batch("COMMIT"){Ok(())=>return Ok(value),Err(error)=>("commit",Box::new(error) as Box<dyn std::error::Error+Send+Sync>)},
   Err(error)=>("operation",error),
  };
  let rollback=self.db.execute_batch("ROLLBACK").err();let rollback_confirmed=rollback.is_none();
  Err(Box::new(TransactionFailure{phase,primary,rollback,rollback_confirmed}))
 }
 /// Rebuild only derived indexes from the original committed raw chunks, in
 /// receipt order. No raw bytes or immutable observation bindings are rewritten.
 /// Bounded chunk pages also keep this maintenance path independent of total size.
 pub fn rebuild_indexes(&mut self)->Result<()> {
  self.db.execute_batch("BEGIN IMMEDIATE")?;
  let result=(||->Result<()>{
   self.db.execute_batch("DELETE FROM frames; DELETE FROM attachments; DELETE FROM reports; DELETE FROM defects; DELETE FROM sqlite_sequence WHERE name IN ('reports','defects'); UPDATE observations SET durable=0,pending=X'',line_start=0,oversized=0;")?;
   let mut after=0i64;
   loop {
    let rows:Vec<(i64,String,u64,Vec<u8>)>=self.db.prepare("SELECT rowid,obs,start,bytes FROM chunks WHERE rowid>? ORDER BY rowid LIMIT 100")?.query_map([after],|r|Ok((r.get(0)?,r.get(1)?,unsigned(r,2)?,r.get(3)?)))?.collect::<mrc_reporting::sqlite::Result<_>>()?;
    if rows.is_empty(){break;}
    for (sequence,obs,start,bytes) in rows {
     self.index_bytes(&obs,&bytes)?;
     self.db.execute("UPDATE observations SET durable=? WHERE id=?",params![i64::try_from(start+bytes.len() as u64)?,obs])?;after=sequence;
    }
   }
   let mut after=String::new();
   loop {
    let rows:Vec<(String,u64)>=self.db.prepare("SELECT id,line_start FROM observations WHERE id>? AND settlement IS NOT NULL AND length(pending)>0 ORDER BY id LIMIT 100")?.query_map([&after],|r|Ok((r.get(0)?,unsigned(r,1)?)))?.collect::<mrc_reporting::sqlite::Result<_>>()?;
    if rows.is_empty(){break;}for (id,start) in rows{self.defect(&id,start,"partial_trailing_frame")?;after=id;}
   }Ok(())
  })();self.finish_transaction(result)
 }
 fn defect(&self,obs:&str,start:u64,code:&str)->Result<()>{self.db.execute("INSERT INTO defects(obs,start,code) VALUES(?,?,?)",params![obs,i64::try_from(start)?,code])?;Ok(())}
 fn index_bytes(&self,obs:&str,bytes:&[u8])->Result<()>{
  let(mut pending,mut start,mut oversized):(Vec<u8>,u64,bool)=self.db.query_row("SELECT pending,line_start,oversized FROM observations WHERE id=?",[obs],|r|Ok((r.get(0)?,unsigned(r,1)?,r.get(2)?)))?;
  let durable:u64=self.db.query_row("SELECT durable FROM observations WHERE id=?",[obs],|r|unsigned(r,0))?;
  for (i,b) in bytes.iter().enumerate(){
   if !oversized{pending.push(*b);if pending.len()>report::FRAME_BYTES{pending.clear();oversized=true;self.defect(obs,start,"oversized_frame")?;}}
   if *b==b'\n'{
    if !oversized{match protocol::codec::decode::<Frame>(&pending[..pending.len()-1],report::FRAME_BYTES-1){Ok(frame)=>self.index_frame(obs,start,pending.len(),frame)?,Err(_)=>self.defect(obs,start,"invalid_frame")?,}}
    pending.clear();oversized=false;start=durable+i as u64+1;
   }
  }
  self.db.execute("UPDATE observations SET pending=?,line_start=?,oversized=? WHERE id=?",params![pending,i64::try_from(start)?,oversized,obs])?;Ok(())
 }
 fn index_frame(&self,obs:&str,start:u64,length:usize,frame:Frame)->Result<()>{
  match frame{
   Frame::Report(r)=>{
    let previous:Option<(String,u64,usize)>=self.db.query_row("SELECT obs,start,length FROM reports WHERE id=? ORDER BY seq LIMIT 1",[&r.report_id],|row|Ok((row.get(0)?,unsigned(row,1)?,unsigned(row,2)? as usize))).optional()?;
    // An exact retry is handled at append's occupied byte range. A repeated
    // header elsewhere creates ambiguous attachment ownership even when header
    // bytes match; preserve both physical occurrences and expose the conflict.
    let conflict=previous.is_some();
    self.db.execute("INSERT INTO reports(id,obs,start,length,trace,instance,request,level,code,timestamp,conflict) VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![r.report_id,obs,i64::try_from(start)?,i64::try_from(length)?,r.trace_id.map(|t|t.to_string()),r.instance_id,r.request_id,if r.level==report::Level::Error{"error"}else{"warning"},r.code,r.timestamp_ms,conflict])?;
    let seq=self.db.last_insert_rowid();
    if conflict{self.db.execute("UPDATE reports SET conflict=1 WHERE id=?",[&r.report_id])?;self.defect(obs,start,"report_identity_conflict")?;}
    if let Some(attachments)=r.attachments{for a in attachments{self.db.execute("INSERT INTO attachments(report_seq,name) VALUES(?,?)",params![seq,a.name])?;}}
   },
   Frame::Evidence(e)=>{
    let row:Option<(i64,u64,bool,Option<String>)>=self.db.query_row("SELECT r.seq,a.received,a.valid,a.end_frame FROM reports r JOIN attachments a ON a.report_seq=r.seq WHERE r.id=? AND r.obs=? AND a.name=? AND r.conflict=0",params![e.report_id,obs,e.name],|r|Ok((r.get(0)?,unsigned(r,1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((seq,received,valid,end))=row else{return self.defect(obs,start,"unresolved_attachment");};
    let bytes=STANDARD.decode(&e.data_base64)?;
    if !valid||end.is_some()||received!=e.offset{self.db.execute("UPDATE attachments SET valid=0 WHERE report_seq=? AND name=?",params![seq,e.name])?;return self.defect(obs,start,"attachment_range_conflict");}
    self.db.execute("INSERT INTO frames(obs,start,length,report_seq,name,eoffset,elen) VALUES(?,?,?,?,?,?,?)",params![obs,i64::try_from(start)?,i64::try_from(length)?,seq,e.name,i64::try_from(e.offset)?,i64::try_from(bytes.len())?])?;
    self.db.execute("UPDATE attachments SET received=? WHERE report_seq=? AND name=?",params![i64::try_from(received+bytes.len()as u64)?,seq,e.name])?;
   },
   Frame::End(e)=>{
    let row:Option<(i64,u64,bool,Option<String>)>=self.db.query_row("SELECT r.seq,a.received,a.valid,a.end_frame FROM reports r JOIN attachments a ON a.report_seq=r.seq WHERE r.id=? AND r.obs=? AND a.name=? AND r.conflict=0",params![e.report_id,obs,e.name],|r|Ok((r.get(0)?,unsigned(r,1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((seq,received,valid,end))=row else{return self.defect(obs,start,"unresolved_attachment_end");};
    let mut hash=Sha256::new();let mut offset=0;
    while offset<received{let b=self.evidence(seq,&e.name,offset,READ_BYTES.min((received-offset)as usize))?;if b.is_empty(){return Err(fail("attachment index range missing"));}offset+=b.len()as u64;hash.update(b);}
    let valid=valid&&end.is_none()&&received==e.bytes_emitted&&format!("{:x}",hash.finalize())==e.sha256;
    if !valid{self.defect(obs,start,"attachment_end_conflict")?;}
    self.db.execute("UPDATE attachments SET valid=?,end_frame=? WHERE report_seq=? AND name=?",params![valid,serde_json::to_string(&e)?,seq,e.name])?;
   }
  }Ok(())
 }
 fn settle(&self,s:Settle)->Result<Value>{
  self.db.execute_batch("BEGIN IMMEDIATE")?;
  let result=(||{
   let exists:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM observations WHERE id=?)",[&s.observation_id],|r|r.get(0))?;
   if !exists {
    let descriptor=s.descriptor.as_ref().ok_or_else(||fail("initial_descriptor_required"))?;
    if s.observed_bytes!=0||s.process["abnormal"]!=true{return Err(fail("empty_observation_requires_abnormal_boundary"));}
    self.db.execute("INSERT INTO observations(id,descriptor) VALUES(?,?)",params![s.observation_id,serde_json::to_string(descriptor)?])?;
   }
   let(durable,pending,start,previous,descriptor):(u64,Vec<u8>,u64,Option<String>,String)=self.db.query_row("SELECT durable,pending,line_start,settlement,descriptor FROM observations WHERE id=?",[&s.observation_id],|r|Ok((unsigned(r,0)?,r.get(1)?,unsigned(r,2)?,r.get(3)?,r.get(4)?)))?;
   if s.descriptor.as_ref().is_some_and(|d|serde_json::to_string(d).expect("descriptor")!=descriptor){return Err(fail("descriptor_conflict"));}
   if s.observed_bytes<durable{return Err(fail("settlement_understates_received_bytes"));}
   let encoded=serde_json::to_string(&s)?;
   if let Some(previous)=previous{if previous!=encoded{return Err(fail("settlement_conflict"));}}
   else {if !pending.is_empty(){self.defect(&s.observation_id,start,"partial_trailing_frame")?;}self.db.execute("UPDATE observations SET settlement=? WHERE id=?",params![encoded,s.observation_id])?;}
   Ok(json!({"observation_id":s.observation_id,"durable_through":durable,"settled":true}))
  })();
  self.finish_transaction(result)
 }
 fn raw(&self,obs:&str,offset:u64,length:usize)->Result<Vec<u8>>{
  let exists:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM observations WHERE id=?)",[obs],|r|r.get(0))?;
  if !exists{return Err(fail("not_retained"));}
  let mut q=self.db.prepare("SELECT start,bytes FROM chunks WHERE obs=? AND start+length(bytes)>? AND start<? ORDER BY start")?;
  let rows=q.query_map(params![obs,i64::try_from(offset)?,i64::try_from(offset+length as u64)?],|r|Ok((unsigned(r,0)?,r.get::<_,Vec<u8>>(1)?)))?;
  let mut result=Vec::new();for row in rows{let(start,b)=row?;let from=offset.saturating_sub(start)as usize;let to=b.len().min((offset+length as u64-start)as usize);if from<to{result.extend_from_slice(&b[from..to]);}}Ok(result)
 }
 fn report_seq(&self,id:&str)->Result<i64>{
  let row:Option<(i64,bool)>=self.db.query_row("SELECT seq,conflict FROM reports WHERE id=? ORDER BY seq LIMIT 1",[id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
  match row{None=>Err(fail("not_retained")),Some((_,true))=>Err(fail("report_identity_conflict")),Some((seq,false))=>Ok(seq)}
 }
 fn evidence(&self,seq:i64,name:&str,offset:u64,length:usize)->Result<Vec<u8>>{
  let exists:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM attachments WHERE report_seq=? AND name=?)",params![seq,name],|r|r.get(0))?;
  if !exists{return Err(fail("not_retained"));}
  let mut statement=self.db.prepare("SELECT obs,start,length,eoffset FROM frames WHERE report_seq=? AND name=? AND eoffset+elen>? AND eoffset<? ORDER BY eoffset")?;
  let rows=statement.query_map(params![seq,name,i64::try_from(offset)?,i64::try_from(offset+length as u64)?],|r|Ok((r.get(0)?,unsigned(r,1)?,unsigned(r,2)? as usize,unsigned(r,3)?)))?;
  let mut result=Vec::new();for row in rows{let(obs,start,len,eoffset):(String,u64,usize,u64)=row?;let b=self.raw(&obs,start,len)?;let Frame::Evidence(e)=protocol::codec::decode::<Frame>(&b,report::FRAME_BYTES)? else{return Err(fail("invalid evidence index"));};let data=STANDARD.decode(e.data_base64)?;let from=offset.saturating_sub(eoffset)as usize;let to=data.len().min((offset+length as u64-eoffset)as usize);if from<to{result.extend_from_slice(&data[from..to]);}}Ok(result)
 }
 fn get(&self,id:&str)->Result<Value>{
  let seq=self.report_seq(id)?;let(obs,start,length):(String,u64,usize)=self.db.query_row("SELECT obs,start,length FROM reports WHERE seq=?",[seq],|r|Ok((r.get(0)?,unsigned(r,1)?,unsigned(r,2)? as usize)))?;
  let header:report::Report=serde_json::from_slice(&self.raw(&obs,start,length)?)?;
  let mut attachments=Vec::new();let rows=self.db.prepare("SELECT name,received,valid,end_frame FROM attachments WHERE report_seq=? ORDER BY name")?.query_map([seq],|r|Ok((r.get::<_,String>(0)?,unsigned(r,1)?,r.get::<_,bool>(2)?,r.get::<_,Option<String>>(3)?)))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
  for(name,received,valid,end)in rows{let end=end.map(|e|serde_json::from_str::<report::EvidenceEnd>(&e)).transpose()?;attachments.push(AttachmentStatus{name,bytes_received:received,valid,report_complete:valid&&end.is_some(),end});}
  let(durable,settlement):(u64,Option<String>)=self.db.query_row("SELECT durable,settlement FROM observations WHERE id=?",[&obs],|r|Ok((unsigned(r,0)?,r.get(1)?)))?;
  Ok(serde_json::to_value(GetResult{header,sequence:u64::try_from(seq)?,observation_id:obs,attachments,storage:StorageStatus{durable_through:durable,settlement:settlement.map(|s|serde_json::from_str::<Settle>(&s)).transpose()?}})?)
 }
 fn list(&self,q:List)->Result<Value>{
  let level=q.level.map(|l|if l==report::Level::Error{"error"}else{"warning"});
  let trace=q.trace_id.map(|t|t.to_string());
  let rows:Vec<(u64,String,String,String,String,i64,bool)>=self.db.prepare("SELECT seq,id,obs,level,code,timestamp,conflict FROM reports WHERE seq>? AND (? IS NULL OR trace=?) AND (? IS NULL OR id=?) AND (? IS NULL OR obs=?) AND (? IS NULL OR instance=?) AND (? IS NULL OR request=?) AND (? IS NULL OR level=?) AND (? IS NULL OR code=?) AND (? IS NULL OR timestamp>=?) ORDER BY seq LIMIT ?")?.query_map(params![i64::try_from(q.after)?,trace,trace,q.report_id,q.report_id,q.observation_id,q.observation_id,q.instance_id,q.instance_id,q.request_id,q.request_id,level,level,q.code,q.code,q.since_ms,q.since_ms,i64::try_from(q.limit)?],|r|Ok((unsigned(r,0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?.collect::<mrc_reporting::sqlite::Result<_>>()?;
  let mut entries=vec![];let mut after=q.after;let mut size=0;
  for(seq,id,obs,level,code,time,conflict)in rows{let v=ReportSummary{sequence:seq,report_id:id,observation_id:obs,level:serde_json::from_value(json!(level))?,code,timestamp_ms:time,identity_conflict:conflict};let n=serde_json::to_vec(&v)?.len();if size+n>1024*1024{break;}entries.push(v);size+=n;after=seq;}
  Ok(serde_json::to_value(ListResult{reports:entries,next_after:after})?)
 }
 fn observation(&self,q:GetObservation)->Result<Value>{
  let(descriptor,durable,settlement):(String,u64,Option<String>)=self.db.query_row("SELECT descriptor,durable,settlement FROM observations WHERE id=?",[&q.observation_id],|r|Ok((r.get(0)?,unsigned(r,1)?,r.get(2)?))).optional()?.ok_or_else(||fail("not_retained"))?;
  let rows:Vec<(u64,u64,String)>=self.db.prepare("SELECT seq,start,code FROM defects WHERE obs=? AND seq>? ORDER BY seq LIMIT 100")?.query_map(params![q.observation_id,i64::try_from(q.after)?],|r|Ok((unsigned(r,0)?,unsigned(r,1)?,r.get(2)?)))?.collect::<mrc_reporting::sqlite::Result<_>>()?;
  let after=rows.last().map_or(q.after,|r|r.0);let defects:Vec<_>=rows.into_iter().map(|(seq,start,code)|ParsingDefect{sequence:seq,offset:start,code}).collect();
  Ok(serde_json::to_value(ObservationResult{observation_id:q.observation_id,descriptor:serde_json::from_str::<Descriptor>(&descriptor)?,durable_through:durable,settlement:settlement.map(|s|serde_json::from_str::<Settle>(&s)).transpose()?,defects,next_after:after})?)
 }
}

fn unsigned(row:&rusqlite::Row<'_>,index:usize)->rusqlite::Result<u64>{
 let n:i64=row.get(index)?;
 u64::try_from(n).map_err(|e|rusqlite::Error::FromSqlConversionFailure(index,rusqlite::types::Type::Integer,Box::new(e)))
}
