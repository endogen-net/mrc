mod common;
use common::{database,invoke};
use serde_json::{Value,json};
#[test]
fn retained_goal_export_is_read_only_and_upgrade_preserves_history_and_queue_identity(){
 let (_dir,db)=database();
 let history=invoke(&db,vec![json!({"op":"interaction_record","scope_id":"scope","expected_history_head":0,"input":"original","execution":{},"settlement":{"outcome":"completed","conversation":[],"response":null}})])[0]["result"]["interaction"].clone();
 let sql=rusqlite::Connection::open(&db).unwrap();sql.execute_batch("PRAGMA foreign_keys=ON;
 CREATE TABLE goals(id TEXT PRIMARY KEY NOT NULL,name TEXT UNIQUE NOT NULL,purpose TEXT NOT NULL,scope_id TEXT NOT NULL,runtime_ref TEXT NOT NULL,revision INTEGER NOT NULL DEFAULT 0);
 CREATE TABLE goal_locations(goal_id TEXT NOT NULL REFERENCES goals(id),host TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(goal_id,host,path));
 CREATE TABLE activities(trace_id TEXT PRIMARY KEY,selection_json TEXT NOT NULL);
 INSERT INTO goals VALUES('g1','first','purpose','scope','frontend',5);INSERT INTO goals VALUES('g2','second','purpose','other','backend',8);
 INSERT INTO goal_locations VALUES('g1','remote','/project');INSERT INTO activities VALUES('old-trace','{\"retained\":true}');
 DROP TABLE IF EXISTS goal_queue_items;DROP TABLE IF EXISTS goal_queues;
 CREATE TABLE goal_queues(goal_id TEXT PRIMARY KEY REFERENCES goals(id),paused INTEGER NOT NULL DEFAULT 0,next_position INTEGER NOT NULL DEFAULT 1);
 CREATE TABLE goal_queue_items(id TEXT PRIMARY KEY,goal_id TEXT NOT NULL REFERENCES goal_queues(goal_id),position INTEGER NOT NULL,revision INTEGER NOT NULL DEFAULT 0,text TEXT NOT NULL,input_origin TEXT NOT NULL,execution TEXT NOT NULL,status TEXT NOT NULL DEFAULT 'pending',created_at TEXT NOT NULL DEFAULT 'then',claim_id TEXT UNIQUE,claimed_at TEXT,settled_at TEXT,result TEXT,UNIQUE(goal_id,position));
 CREATE UNIQUE INDEX goal_queue_active_claim ON goal_queue_items(goal_id) WHERE status='claimed';
 INSERT INTO goal_queues VALUES('g1',1,2);INSERT INTO goal_queue_items(id,goal_id,position,text,input_origin,execution,status,claim_id) VALUES('queued','g1',1,'keep','user','{}','claimed','claim'); UPDATE goal_queue_items SET claimed_at='then';
 ALTER TABLE scoped_interactions DROP COLUMN history_note; DROP INDEX interaction_actor; ALTER TABLE scoped_interactions DROP COLUMN actor_json; PRAGMA user_version=8;").unwrap();drop(sql);
 let before=std::fs::read(&db).unwrap();
 let first=invoke(&db,vec![json!({"op":"database_export_goals","limit":1})])[0]["result"].clone();assert_eq!(first["entries"][0]["id"],"g1");assert_eq!(first["entries"][0]["revision"],5);assert_eq!(first["entries"][0]["locations"][0]["host"],"remote");assert_eq!(first["next_after_id"],"g1");
 assert_eq!(first["entries"][0]["instructions"],"purpose");assert!(first["entries"][0].get("purpose").is_none());
 let next=invoke(&db,vec![json!({"op":"database_export_goals","after_id":"g1","limit":1})])[0]["result"].clone();assert_eq!(next["entries"][0]["id"],"g2");assert!(next["next_after_id"].is_null());assert_eq!(std::fs::read(&db).unwrap(),before);
 assert_eq!(invoke(&db,vec![json!({"op":"database_init"})])[0]["result"]["schema_version"],13);
 assert_eq!(invoke(&db,vec![json!({"op":"interaction_get","interaction_id":history["id"]})])[0]["result"]["interaction"],history);
 assert_eq!(invoke(&db,vec![json!({"op":"database_export_goals","limit":1})])[0]["result"],first);
 let sql=rusqlite::Connection::open(&db).unwrap();assert_eq!(sql.query_row("SELECT selection_json FROM activities",[],|r|r.get::<_,String>(0)).unwrap(),"{\"retained\":true}");assert_eq!(sql.query_row("SELECT claim_id FROM goal_queue_items WHERE id='queued'",[],|r|r.get::<_,String>(0)).unwrap(),"claim");drop(sql);
 let r=invoke(&db,vec![json!({"op":"database_export_queues","limit":100})])[0].clone();assert_eq!(r["result"]["queues"][0]["items"][0]["claim_id"],"claim");
 let sql=rusqlite::Connection::open(&db).unwrap();assert!(sql.prepare("PRAGMA foreign_key_check").unwrap().query([]).unwrap().next().unwrap().is_none());
 let original:Value=serde_json::from_str(&sql.query_row("SELECT input_json FROM scoped_interactions WHERE id=?1",[history["id"].as_str().unwrap()],|r|r.get::<_,String>(0)).unwrap()).unwrap();assert_eq!(original,"original");
}
