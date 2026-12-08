mod common;
use common::{database,invoke,runtime};
use serde_json::{Value,json};
fn legacy()->(tempfile::TempDir,std::path::PathBuf,Value){
 let (dir,db)=database();
 let interaction=invoke(&db,vec![json!({"op":"interaction_record","scope_id":"scope","expected_history_head":0,"input":"original input","execution":{},"settlement":{"outcome":"completed","conversation":[],"response":null}})])[0]["result"]["interaction"].clone();
 let sql=rusqlite::Connection::open(&db).unwrap();
 sql.execute_batch("DROP TABLE IF EXISTS goal_queue_items;DROP TABLE IF EXISTS goal_queues;DROP TABLE IF EXISTS activities;DROP TABLE IF EXISTS goal_locations;DROP TABLE IF EXISTS goals;
 CREATE TABLE runtimes(id TEXT PRIMARY KEY NOT NULL,name TEXT UNIQUE NOT NULL,definition TEXT NOT NULL);
 CREATE TABLE goals(id TEXT PRIMARY KEY NOT NULL,name TEXT UNIQUE NOT NULL,purpose TEXT NOT NULL,scope_id TEXT NOT NULL,runtime_id TEXT NOT NULL REFERENCES runtimes(id));
 CREATE TABLE goal_locations(goal_id TEXT NOT NULL REFERENCES goals(id),host TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(goal_id,host,path));
 CREATE INDEX location_goals ON goal_locations(host,path,goal_id);
 CREATE TABLE activities(trace_id TEXT PRIMARY KEY NOT NULL,host_id TEXT NOT NULL,goal_id TEXT REFERENCES goals(id),scope_id TEXT,revision INTEGER NOT NULL DEFAULT 0,phase TEXT NOT NULL,selection_json TEXT NOT NULL,completion_json TEXT,created_at TEXT NOT NULL DEFAULT 'then',updated_at TEXT NOT NULL DEFAULT 'then');
 CREATE UNIQUE INDEX goal_active ON activities(goal_id) WHERE phase IN ('accepted','auth','context','run');
 CREATE TABLE goal_queues(goal_id TEXT PRIMARY KEY REFERENCES goals(id),paused INTEGER NOT NULL DEFAULT 0,next_position INTEGER NOT NULL DEFAULT 1);
 CREATE TABLE goal_queue_items(id TEXT PRIMARY KEY,goal_id TEXT NOT NULL REFERENCES goal_queues(goal_id),position INTEGER NOT NULL,revision INTEGER NOT NULL DEFAULT 0,text TEXT NOT NULL,input_origin TEXT NOT NULL,execution TEXT NOT NULL,status TEXT NOT NULL DEFAULT 'pending',created_at TEXT NOT NULL DEFAULT 'then',claim_id TEXT UNIQUE,claimed_at TEXT,settled_at TEXT,result TEXT,UNIQUE(goal_id,position));
 CREATE UNIQUE INDEX goal_queue_active_claim ON goal_queue_items(goal_id) WHERE status='claimed';
 ALTER TABLE scoped_interactions DROP COLUMN history_note; DROP INDEX interaction_actor; ALTER TABLE scoped_interactions DROP COLUMN actor_json;
 CREATE UNIQUE INDEX scope_pending ON scoped_interactions(scope_id) WHERE lifecycle='pending' AND scope_id IS NOT NULL;
 PRAGMA user_version=7;").unwrap();
 let definition=runtime();sql.execute("INSERT INTO runtimes VALUES('r','frontend',?1)",[definition.to_string()]).unwrap();
 sql.execute_batch(" INSERT INTO goals VALUES('g','old','purpose','scope','r'); INSERT INTO goal_locations VALUES('g','local','/same');
 INSERT INTO goal_queues VALUES('g',1,2);INSERT INTO goal_queue_items(id,goal_id,position,text,input_origin,execution) VALUES('q','g',1,'keep work','user','{}');
").unwrap();
 let goal=json!({"id":"g","name":"old","purpose":"purpose","scope_id":"scope","runtime_id":"r","locations":[{"host":"local","path":"/same"}]});
 let selection=json!({"goal":goal,"runtime":{"id":"r","name":"frontend","definition":definition},"submission":{"selection":{"type":"goal","goal":{"name":"old"}},"prompt":"original","origin":{"host":"local","path":"/same"},"overrides":{"model":"old-model","effort":"low"}}});
 sql.execute("INSERT INTO activities(trace_id,host_id,goal_id,scope_id,phase,selection_json) VALUES('12345678-1234-4234-8234-123456789abc','host','g','scope','failed',?1)",[selection.to_string()]).unwrap();
 drop(sql);assert_eq!(interaction["input"],"original input");(dir,db,selection)
}
fn migration()->Value{json!({"op":"database_migrate","runtime_references":[{"id":"r","runtime_ref":"frontend","expected_definition":runtime()}]})}
#[test]
fn explicit_migration_removes_registry_and_preserves_history_snapshots_and_queues(){
 let (_dir,db,old)=legacy();
 assert_eq!(invoke(&db,vec![json!({"op":"database_init"})])[0]["code"],"unsupported_database");
 let exported=invoke(&db,vec![json!({"op":"database_export_runtimes"})]);let normalized:mrc_discovery_protocol::interfaces::submit::RuntimeDefinition=serde_json::from_value(runtime()).unwrap();assert_eq!(exported[0]["result"]["runtimes"][0]["definition"],serde_json::to_value(normalized).unwrap());
 assert_eq!(invoke(&db,vec![migration()])[0]["result"]["schema_version"],13);
 let rows=invoke(&db,vec![json!({"op":"database_export_goals","limit":100}),json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":100})]);
 assert_eq!(rows[0]["result"]["entries"][0]["runtime_ref"],"frontend");assert_eq!(rows[0]["result"]["entries"][0]["revision"],0);
 assert_eq!(rows[1]["result"]["entries"][0]["input"],"original input");
 let sql=rusqlite::Connection::open(&db).unwrap();
 let text:String=sql.query_row("SELECT selection_json FROM activities",[],|r|r.get(0)).unwrap();let a:Value=serde_json::from_str(&text).unwrap();assert_eq!(a["legacy_selection"],old);assert_eq!(a["submission"]["runtime"]["execution"]["settings"]["model"],"old-model");assert_eq!(a["submission"]["runtime"]["execution"]["settings"]["reasoning_effort"],"low");
 assert_eq!(sql.query_row("SELECT count(*) FROM sqlite_schema WHERE name='scope_pending'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
 assert_eq!(sql.query_row("SELECT count(*) FROM sqlite_schema WHERE name='runtimes'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
 assert_eq!(sql.query_row("SELECT text FROM goal_queue_items WHERE id='q'",[],|r|r.get::<_,String>(0)).unwrap(),"keep work");assert_eq!(sql.query_row("SELECT paused FROM goal_queues WHERE goal_id='g'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
 let foreign_keys:Vec<String>=sql.prepare("PRAGMA foreign_key_check").unwrap().query_map([],|r|r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();assert!(foreign_keys.is_empty());
 assert_eq!(invoke(&db,vec![json!({"op":"runtime_get","runtime":{"id":"r"}})])[0]["code"],"invalid_request");
}
#[test]
fn migration_rejects_active_work_and_changed_exports_without_partial_database_changes(){
 let (_dir,db,old)=legacy();let sql=rusqlite::Connection::open(&db).unwrap();sql.execute("UPDATE activities SET phase='run'",[]).unwrap();drop(sql);
 assert_eq!(invoke(&db,vec![migration()])[0]["code"],"conflict");
 let sql=rusqlite::Connection::open(&db).unwrap();sql.execute("UPDATE activities SET phase='failed'",[]).unwrap();drop(sql);
 let mut stale=migration();stale["runtime_references"][0]["expected_definition"]["account"]=json!("other");assert_eq!(invoke(&db,vec![stale])[0]["code"],"conflict");
 let sql=rusqlite::Connection::open(&db).unwrap();assert_eq!(sql.query_row("PRAGMA user_version",[],|r|r.get::<_,i64>(0)).unwrap(),7);
 let selected:String=sql.query_row("SELECT selection_json FROM activities",[],|r|r.get(0)).unwrap();assert_eq!(serde_json::from_str::<Value>(&selected).unwrap(),old);
}
