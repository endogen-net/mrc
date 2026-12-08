//! Read-only export of retained legacy goal definitions. No active goal registry.
use crate::error::{Error,Result};
use mrc_discovery_protocol::interfaces::goal::{Goal,GoalDefinition,Location};
use mrc_reporting::sqlite::{Connection};use rusqlite::{params};
use serde_json::{Value,json};
pub const SCHEMA:&str=r#"
CREATE TABLE goals(id TEXT PRIMARY KEY NOT NULL,name TEXT UNIQUE NOT NULL,purpose TEXT NOT NULL,scope_id TEXT NOT NULL,runtime_ref TEXT NOT NULL,revision INTEGER NOT NULL DEFAULT 0);
CREATE TABLE goal_locations(goal_id TEXT NOT NULL REFERENCES goals(id),host TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(goal_id,host,path));
CREATE INDEX location_goals ON goal_locations(host,path,goal_id);
CREATE TABLE activities(trace_id TEXT PRIMARY KEY NOT NULL,host_id TEXT NOT NULL,goal_id TEXT REFERENCES goals(id),scope_id TEXT,revision INTEGER NOT NULL DEFAULT 0,phase TEXT NOT NULL,selection_json TEXT NOT NULL,completion_json TEXT,created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')));
CREATE UNIQUE INDEX goal_active ON activities(goal_id) WHERE phase IN ('accepted','auth','context','run');
"#;
pub fn export(db:&Connection,after_id:Option<String>,limit:usize)->Result<Value>{
 let app:i64=db.query_row("PRAGMA application_id",[],|r|r.get(0))?;
 let version:i64=db.query_row("PRAGMA user_version",[],|r|r.get(0))?;
 if app!=0x4d524353||!(8..=i64::from(mrc_discovery_protocol::interfaces::state::DATABASE_SCHEMA_VERSION)).contains(&version){return Err(Error::new("unsupported_database","goal export requires State version 8 through 13; migrate older runtime references first"));}
 let exists:i64=db.query_row("SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='goals'",[],|r|r.get(0))?;
 if exists==0{return Ok(json!({"entries":[],"next_after_id":null}));}
 let mut entries=db.prepare("SELECT id,name,purpose,scope_id,runtime_ref,revision FROM goals WHERE (?1 IS NULL OR id>?1) ORDER BY id LIMIT ?2")?.query_map(params![after_id,limit as i64+1],|r|Ok(Goal{commands:Vec::new(),resources:Default::default(),active:true,id:r.get(0)?,revision:r.get(5)?,definition:GoalDefinition{name:r.get(1)?,instructions:r.get(2)?,scope_id:r.get(3)?,runtime_ref:r.get(4)?,locations:vec![],model:None,reasoning_effort:None,account:None,inline_tool_profiles:vec![]}}))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
 let more=entries.len()>limit;entries.truncate(limit);
 for g in &mut entries{g.definition.locations=db.prepare("SELECT host,path FROM goal_locations WHERE goal_id=?1 ORDER BY host,path")?.query_map([&g.id],|r|Ok(Location{host:r.get(0)?,path:r.get(1)?}))?.collect::<mrc_reporting::sqlite::Result<_>>()?;g.validate().map_err(|_|Error::new("database_error","invalid retained goal definition"))?;}
 let next=if more{entries.last().map(|g|g.id.clone())}else{None};Ok(json!({"entries":entries,"next_after_id":next}))
}
