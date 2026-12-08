use mrc_discovery_protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value,json};
use std::{io::Write,path::Path,process::{Command,Stdio}};
const TRACE:&str="12345678-1234-4234-8234-123456789abc";
fn invoke(bin:&str,path:&Path,operation:&str,input:Value)->Value {
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"migration-test","operation":operation,"input":input,"config":{"database_path":path}});
 let mut child=Command::new(bin).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();writeln!(child.stdin.take().unwrap(),"{request}").unwrap();let output=child.wait_with_output().unwrap();
 if output.status.success(){assert!(output.stderr.is_empty());let product:Value=serde_json::from_slice(&output.stdout).unwrap();assert_eq!(product["trace_id"],TRACE);assert_eq!(product["request_id"],"migration-test");product}
 else {assert!(output.stdout.is_empty());let record:Value=error_test::terminal(&output.stderr).unwrap();if record["outcome"]=="rejected"{assert!(record.get("trace_id").is_none());assert!(record.get("request_id").is_none());}else{assert_eq!(record["trace_id"],TRACE);}record}
}
struct Fixture {dir:std::path::PathBuf,state:String,source:std::path::PathBuf,destination:std::path::PathBuf}
impl Fixture {
 fn new()->Self {
  let state=std::env::var("MRC_STATE_TEST_EXECUTABLE").expect("set MRC_STATE_TEST_EXECUTABLE to a freshly built mrc-state");
  let dir=std::env::temp_dir().join(format!("queue-migration-{}",uuid::Uuid::new_v4()));std::fs::create_dir(&dir).unwrap();let source=dir.join("state.sqlite");let destination=dir.join("queue.sqlite");
  let f=Self{dir,state,source,destination};assert_eq!(f.source("database_init",json!({}))["result"]["format"],"mrc-state");f
 }
 fn source(&self,op:&str,input:Value)->Value {invoke(&self.state,&self.source,op,input)}
 fn queue(&self,op:&str,input:Value)->Value {invoke(env!("CARGO_BIN_EXE_mrc-queue"),&self.destination,op,input)}
 fn legacy(&self) {
  let db=rusqlite::Connection::open(&self.source).unwrap();
  db.execute_batch("CREATE TABLE goal_queues(goal_id TEXT PRIMARY KEY,paused INTEGER NOT NULL,next_position INTEGER NOT NULL);
  CREATE TABLE goal_queue_items(id TEXT PRIMARY KEY,goal_id TEXT NOT NULL REFERENCES goal_queues(goal_id),position INTEGER NOT NULL,revision INTEGER NOT NULL,text TEXT NOT NULL,input_origin TEXT NOT NULL,execution TEXT NOT NULL,status TEXT NOT NULL,created_at TEXT NOT NULL,claim_id TEXT UNIQUE,claimed_at TEXT,settled_at TEXT,result TEXT,UNIQUE(goal_id,position));
  CREATE UNIQUE INDEX goal_queue_active_claim ON goal_queue_items(goal_id) WHERE status='claimed';
  INSERT INTO goal_queues VALUES('a',1,8),('z',0,20);
  INSERT INTO goal_queue_items VALUES('done','a',1,3,'settled work','user','{\"model\":\"selected\"}','completed','created','done-claim','claimed','settled','{\"answer\":\"retained\"}');
  INSERT INTO goal_queue_items VALUES('active','a',5,2,'active work','flow','{}','claimed','created','active-claim','claimed',NULL,NULL);
  INSERT INTO goal_queue_items VALUES('pending','a',7,4,'pending work','system','{}','pending','created',NULL,NULL,NULL,NULL);
  PRAGMA user_version=9;").unwrap();
 }
}
impl Drop for Fixture {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.dir);}}
// Even stripping lifecycle metadata cannot turn retained Goal IDs into Queue IDs.
fn pending(queues:&Value)->Value {
 Value::Array(queues.as_array().unwrap().iter().map(|q|json!({"goal_id":q["goal_id"],"next_position":q["next_position"],"items":q["items"].as_array().unwrap().iter().filter(|i|i["status"]=="pending").map(|i|json!({"id":i["id"],"goal_id":i["goal_id"],"position":i["position"],"revision":i["revision"],"text":i["text"],"created_at":i["created_at"]})).collect::<Vec<_>>()})).collect())
}
#[test]
fn legacy_state_export_is_read_only_and_is_not_a_queue_import() {
 let f=Fixture::new();f.legacy();
 let before=std::fs::read(&f.source).unwrap();let a=f.source("database_export_queues",json!({"limit":1}))["result"].clone();assert_eq!(a["next_after_goal"],"a");assert_eq!(a["queues"][0]["next_position"],8);
 let z=f.source("database_export_queues",json!({"limit":1,"after_goal":"a"}))["result"].clone();assert!(z["next_after_goal"].is_null());assert_eq!(std::fs::read(&f.source).unwrap(),before);
 assert_eq!(f.queue("database_import",json!({"queues":a["queues"]}))["code"],"invalid_request");
 assert_eq!(f.queue("database_import",json!({"queues":pending(&a["queues"])}))["code"],"invalid_request");
 assert_eq!(f.queue("database_import",json!({"queues":pending(&z["queues"])}))["code"],"invalid_request");
 let snapshot:mrc_discovery_protocol::interfaces::queue::Snapshot=serde_json::from_value(a["queues"][0].clone()).unwrap();snapshot.validate().unwrap();
 assert!(snapshot.paused);assert_eq!(snapshot.items.len(),3);assert_eq!(snapshot.items[0].status,"completed");assert_eq!(snapshot.items[1].status,"claimed");
 assert_eq!(f.queue("read",json!({"goal":"a","limit":100}))["code"],"invalid_request");
 assert_eq!(f.queue("queue_collections",json!({"queue_ids":["a"]}))["code"],"not_found");
 let queue_id=f.queue("queue_create",json!({}))["result"]["queue_id"].clone();
 assert_ne!(queue_id,"a");assert_eq!(f.queue("queue_take",json!({"queue_id":queue_id}))["result"],json!({"type":"taken","submission":null}));
 assert_eq!(std::fs::read(&f.source).unwrap(),before);
 assert_eq!(f.source("database_export_queues",json!({"limit":1}))["result"],a);
 assert_eq!(std::fs::read(&f.source).unwrap(),before);
}
#[test]
fn retained_workspace_queues_export_without_registry_lookup_or_reinterpretation() {
 let f=Fixture::new();let db=rusqlite::Connection::open(&f.source).unwrap();db.execute_batch("CREATE TABLE workspace_queues(workspace_id TEXT PRIMARY KEY,paused INTEGER NOT NULL,next_position INTEGER NOT NULL);
 CREATE TABLE queue_items(id TEXT PRIMARY KEY,workspace_id TEXT NOT NULL,position INTEGER NOT NULL,revision INTEGER NOT NULL,text TEXT NOT NULL,input_origin TEXT NOT NULL,execution TEXT NOT NULL,status TEXT NOT NULL,created_at TEXT NOT NULL,claim_id TEXT,claimed_at TEXT,settled_at TEXT,result TEXT);
 INSERT INTO workspace_queues VALUES('old-workspace',1,6);INSERT INTO queue_items VALUES('old-item','old-workspace',5,2,'keep','user','{}','pending','then',NULL,NULL,NULL,NULL);
 DROP INDEX interaction_trace;ALTER TABLE scoped_interactions DROP COLUMN trace_id; PRAGMA user_version=6;").unwrap();drop(db);
 let before=std::fs::read(&f.source).unwrap();
 let old=f.source("database_export_queues",json!({"limit":100}))["result"].clone();assert_eq!(old["queues"][0]["goal_id"],"old-workspace");
 assert_eq!(f.source("database_export_queues",json!({"limit":100}))["result"],old);
 assert_eq!(std::fs::read(&f.source).unwrap(),before);
 assert_eq!(f.queue("database_import",json!({"queues":pending(&old["queues"])}))["code"],"invalid_request");
 assert_eq!(f.queue("queue_collections",json!({"queue_ids":["old-workspace"]}))["code"],"not_found");
}

#[test]
fn old_formats_are_never_reinterpreted_or_automatically_migrated() {
 use std::os::unix::fs::PermissionsExt;
 for version in [1,2] {
  let path=std::env::temp_dir().join(format!("queue-old-format-{}.sqlite",uuid::Uuid::new_v4()));
  let db=rusqlite::Connection::open(&path).unwrap();
  db.execute_batch(&format!("PRAGMA application_id=1297236817; PRAGMA user_version={version};
   CREATE TABLE goal_queues(goal_id TEXT PRIMARY KEY,next_position INTEGER NOT NULL);
   CREATE TABLE goal_queue_items(id TEXT PRIMARY KEY,goal_id TEXT,position INTEGER,revision INTEGER,text TEXT,created_at TEXT);
   INSERT INTO goal_queues VALUES('a',2);INSERT INTO goal_queue_items VALUES('retained','a',1,0,'keep','then');")).unwrap();drop(db);
  std::fs::set_permissions(&path,std::fs::Permissions::from_mode(0o600)).unwrap();
  let before=std::fs::read(&path).unwrap();
  assert_eq!(invoke(env!("CARGO_BIN_EXE_mrc-queue"),&path,"queue_create",json!({}))["code"],"database_error");
  assert_eq!(std::fs::read(&path).unwrap(),before);
  std::fs::remove_file(path).unwrap();
 }
}
