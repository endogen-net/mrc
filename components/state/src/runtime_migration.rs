//! Explicit version-7 migration. State returns export data; the client owns files.
use crate::error::{Error,Result};
use mrc_discovery_protocol::interfaces::submit::{LegacyRuntime,RuntimeMapping};
use mrc_reporting::sqlite::{Connection};use rusqlite::{params};
use serde_json::{Value,json};
fn legacy(db:&Connection)->Result<()> {
 let app:i64=db.query_row("PRAGMA application_id",[],|r|r.get(0))?;
 let version:i64=db.query_row("PRAGMA user_version",[],|r|r.get(0))?;
 if app!=0x4d524353||version!=7{return Err(Error::new("unsupported_database","runtime export/migration requires a version-7 State database"));}Ok(())
}
pub fn export(db:&Connection)->Result<Value>{
 legacy(db)?;
 let entries=db.prepare("SELECT id,name,definition FROM runtimes ORDER BY id")?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
 let runtimes=entries.into_iter().map(|(id,name,s)|{
  let definition=serde_json::from_str(&s).map_err(|_|Error::new("database_error","invalid legacy runtime"))?;
  Ok(LegacyRuntime{id,name,definition})
 }).collect::<Result<Vec<_>>>()?;
 Ok(json!({"runtimes":runtimes}))
}
pub fn migrate(db:&Connection,mappings:Vec<RuntimeMapping>)->Result<Value>{
 legacy(db)?;
 let active:i64=db.query_row("SELECT count(*) FROM activities WHERE phase IN ('accepted','auth','context','run')",[],|r|r.get(0))?;
 if active!=0{return Err(Error::new("conflict","settle active activities before migrating"));}
 let exports=export(db)?;let entries=exports["runtimes"].as_array().unwrap();
 if entries.len()!=mappings.len(){return Err(Error::new("conflict","migration must map every registered runtime"));}
 for m in &mappings {
  let old=entries.iter().find(|r|r["id"]==m.id).ok_or_else(||Error::new("conflict","runtime changed after export"))?;
  if old["definition"]!=json!(m.expected_definition){return Err(Error::new("conflict","runtime changed after export"));}
 }
 // The new reference column has no foreign key to a runtime registry. Rebuild
 // goals under the same transaction, without renaming the referenced old table.
 db.execute_batch("CREATE TABLE goals_new(id TEXT PRIMARY KEY NOT NULL,name TEXT UNIQUE NOT NULL,purpose TEXT NOT NULL,scope_id TEXT NOT NULL,runtime_ref TEXT NOT NULL,revision INTEGER NOT NULL DEFAULT 0);")?;
 for m in &mappings {
  db.execute("INSERT INTO goals_new(id,name,purpose,scope_id,runtime_ref) SELECT id,name,purpose,scope_id,?2 FROM goals WHERE runtime_id=?1",params![m.id,m.runtime_ref])?;
 }
 let old_count:i64=db.query_row("SELECT count(*) FROM goals",[],|r|r.get(0))?;
 let new_count:i64=db.query_row("SELECT count(*) FROM goals_new",[],|r|r.get(0))?;
 if old_count!=new_count{return Err(Error::new("database_error","unmapped legacy goal"));}
 let selections=db.prepare("SELECT trace_id,selection_json FROM activities")?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
 for (id,text) in selections {
  let old:Value=serde_json::from_str(&text).map_err(|_|Error::new("database_error","invalid historical activity"))?;
  let mut selected=old.clone();selected["legacy_selection"]=old.clone();
  let runtime_id=old["runtime"]["id"].as_str().ok_or_else(||Error::new("database_error","missing historical runtime ID"))?;
  let mapping=mappings.iter().find(|m|m.id==runtime_id).ok_or_else(||Error::new("database_error","unmapped historical runtime"))?;
  let mut runtime=old["runtime"]["definition"].clone();
  for (key,setting) in [("model","model"),("effort","reasoning_effort")] {
   if !old["submission"]["overrides"][key].is_null(){runtime["execution"]["settings"][setting]=old["submission"]["overrides"][key].clone();}
  }
  if !selected["goal"].is_null(){
   selected["goal"].as_object_mut().unwrap().remove("runtime_id");
   selected["goal"]["runtime_ref"]=json!(mapping.runtime_ref);selected["goal"]["revision"]=json!(0);
   selected["submission"]["selection"]=json!({"type":"goal","goal":selected["goal"]});
  }else{selected["submission"]["selection"]=json!({"type":"standalone"});}
  selected["submission"]["runtime"]=runtime;
  selected["submission"].as_object_mut().unwrap().remove("overrides");selected.as_object_mut().unwrap().remove("runtime");
  db.execute("UPDATE activities SET selection_json=?2 WHERE trace_id=?1",params![id,selected.to_string()])?;
 }
 // Foreign keys remain enabled throughout. Copy/drop referencing tables first,
 // then restore them with their original names and constraints.
 db.execute_batch("CREATE TEMP TABLE locations_copy AS SELECT * FROM goal_locations;
 CREATE TEMP TABLE activities_copy AS SELECT * FROM activities;
 CREATE TEMP TABLE queues_copy AS SELECT * FROM goal_queues;
 CREATE TEMP TABLE items_copy AS SELECT * FROM goal_queue_items;
 DROP TABLE goal_queue_items; DROP TABLE goal_queues; DROP TABLE activities; DROP TABLE goal_locations;
 DROP TABLE goals; ALTER TABLE goals_new RENAME TO goals; DROP TABLE runtimes;")?;
 // Reuse the actual current table definitions; only goals already exists.
 let schema=crate::legacy_goals::SCHEMA;
 let start=schema.find("CREATE TABLE goal_locations").unwrap();db.execute_batch(&schema[start..])?;
 db.execute_batch(crate::legacy_queues::SCHEMA)?;
 db.execute_batch("INSERT INTO goal_locations SELECT * FROM locations_copy;
 INSERT INTO activities SELECT * FROM activities_copy;
 INSERT INTO goal_queues SELECT * FROM queues_copy;
 INSERT INTO goal_queue_items SELECT * FROM items_copy;
 DROP TABLE locations_copy; DROP TABLE activities_copy; DROP TABLE queues_copy; DROP TABLE items_copy;")?;
 db.execute_batch(crate::history::ACTOR_SCHEMA)?;
 db.execute_batch(crate::history::NOTE_SCHEMA)?;
 crate::storage::finish_history_schema(db)?;
 Ok(json!({"format":"mrc-state","schema_version":mrc_discovery_protocol::interfaces::state::DATABASE_SCHEMA_VERSION}))
}
