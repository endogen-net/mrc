//! Historical schemas and read-only queue export; no active work-management API.
use crate::error::{Error,Result};
use mrc_reporting::sqlite::{Connection};use rusqlite::{params};
use serde_json::{Value,json};
pub const SCHEMA: &str = r#"
CREATE TABLE goal_queues (
 goal_id TEXT PRIMARY KEY,
 paused INTEGER NOT NULL DEFAULT 0 CHECK(paused IN (0,1)),
 next_position INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE goal_queue_items (
 id TEXT PRIMARY KEY,
 goal_id TEXT NOT NULL REFERENCES goal_queues(goal_id),
 position INTEGER NOT NULL,
 revision INTEGER NOT NULL DEFAULT 0,
 text TEXT NOT NULL,
 input_origin TEXT NOT NULL CHECK(input_origin IN ('user','system','flow')),
 execution TEXT NOT NULL,
 status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','claimed','completed','failed','aborted','unknown')),
 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 claim_id TEXT UNIQUE,
 claimed_at TEXT,
 settled_at TEXT,
 result TEXT,
 UNIQUE(goal_id,position)
);
CREATE UNIQUE INDEX goal_queue_active_claim ON goal_queue_items(goal_id) WHERE status='claimed';

"#;

pub fn export(db:&Connection,after_goal:Option<String>,limit:usize)->Result<Value>{
 let app:i64=db.query_row("PRAGMA application_id",[],|r|r.get(0))?;
 let version:i64=db.query_row("PRAGMA user_version",[],|r|r.get(0))?;
 if app!=0x4d524353||!(4..=i64::from(mrc_discovery_protocol::interfaces::state::DATABASE_SCHEMA_VERSION)).contains(&version){return Err(Error::new("unsupported_database","queue export requires State version 4 through 13"));}
 // Retained workspace and goal queues can coexist after a historical upgrade.
 let tables:Vec<String>=db.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name IN ('goal_queues','workspace_queues') ORDER BY name")?.query_map([],|r|r.get(0))?.collect::<mrc_reporting::sqlite::Result<_>>()?;
 if tables.is_empty(){return Ok(json!({"queues":[],"next_after_goal":null}));}
 let queries:Vec<String>=tables.iter().map(|name|{let key=if name=="goal_queues"{"goal_id"}else{"workspace_id"};format!("SELECT {key} AS goal_id,paused,next_position,'{name}' AS source FROM {name}")}).collect();
 let union=queries.join(" UNION ALL ");
 let duplicates:i64=db.query_row(&format!("SELECT count(*) FROM (SELECT goal_id FROM ({union}) GROUP BY goal_id HAVING count(*)>1)"),[],|r|r.get(0))?;
 if duplicates!=0{return Err(Error::new("conflict","retained workspace and goal queues share an ID; export cannot choose an association"));}
 let mut rows=db.prepare(&format!("SELECT goal_id,paused,next_position,source FROM ({union}) WHERE (?1 IS NULL OR goal_id>?1) ORDER BY goal_id LIMIT ?2"))?.query_map(params![after_goal,limit as i64+1],|r|Ok((mrc_discovery_protocol::interfaces::queue::Snapshot{goal_id:r.get(0)?,paused:r.get(1)?,next_position:r.get(2)?,items:vec![]},r.get::<_,String>(3)?)))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
 let mut sources=Vec::new();let mut snapshots=Vec::new();for (snapshot,source) in rows.drain(..){snapshots.push(snapshot);sources.push(source);}
 let more=snapshots.len()>limit;snapshots.truncate(limit);
 for (queue,source) in snapshots.iter_mut().zip(sources) {
  let (items,key)=if source=="goal_queues"{("goal_queue_items","goal_id")}else{("queue_items","workspace_id")};
  let values=db.prepare(&format!("SELECT id,{key},position,revision,text,input_origin,execution,status,created_at,claim_id,claimed_at,settled_at,result FROM {items} WHERE {key}=?1 ORDER BY position"))?.query_map([&queue.goal_id],|r|{
   let execution:String=r.get(6)?;let result:Option<String>=r.get(12)?;
   let decode=|s:&str|serde_json::from_str::<Value>(s).map_err(|e|rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,Box::new(e)));
   Ok(json!({"id":r.get::<_,String>(0)?,"goal_id":r.get::<_,String>(1)?,"position":r.get::<_,i64>(2)?,"revision":r.get::<_,i64>(3)?,"text":r.get::<_,String>(4)?,"input_origin":r.get::<_,String>(5)?,"execution":decode(&execution)?,"status":r.get::<_,String>(7)?,"created_at":r.get::<_,String>(8)?,"claim_id":r.get::<_,Option<String>>(9)?,"claimed_at":r.get::<_,Option<String>>(10)?,"settled_at":r.get::<_,Option<String>>(11)?,"result":result.as_deref().map(decode).transpose()?}))
  })?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
  queue.items=serde_json::from_value(json!(values)).map_err(|_|Error::new("database_error","invalid retained queue shape"))?;
  queue.validate().map_err(|_|Error::new("database_error","invalid retained queue"))?;
 }
 let next=if more{snapshots.last().map(|q|q.goal_id.clone())}else{None};Ok(json!({"queues":snapshots,"next_after_goal":next}))
}
