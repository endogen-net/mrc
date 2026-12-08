mod common;
use common::{database,invoke};
use serde_json::json;
#[test]
fn state_rejects_goal_and_activity_operations_and_creates_no_registry(){
 let (_dir,db)=database();
 for op in ["goal_create","goal_update","goal_get","goal_list","activity_accept","activity_update","activity_get","activity_list"] {
  assert_eq!(invoke(&db,vec![json!({"op":op})])[0]["code"],"invalid_request");
 }
 let sql=rusqlite::Connection::open(&db).unwrap();
 let count:i64=sql.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('goals','goal_locations','activities')",[],|r|r.get(0)).unwrap();assert_eq!(count,0);
}
#[test]
fn scoped_record_rejects_a_stale_head_before_and_after_settlement(){
 let (_dir,db)=database();let begin=json!({"op":"interaction_record","scope_id":"scope","expected_history_head":0,"input":"prompt","execution":{}});
 let a=invoke(&db,vec![begin.clone()])[0]["result"]["interaction"].clone();assert_eq!(invoke(&db,vec![begin.clone()])[0]["code"],"conflict");
 invoke(&db,vec![json!({"op":"interaction_settle","interaction_id":a["id"],"settlement":{"outcome":"completed","conversation":[],"response":null}})]);
 assert_eq!(invoke(&db,vec![begin.clone()])[0]["code"],"conflict");
 let mut next=begin;next["expected_history_head"]=json!(1);assert_eq!(invoke(&db,vec![next])[0]["result"]["interaction"]["ordinal"],2);
}
#[test]
fn explicit_upgrade_retains_unmapped_workspace_data_and_history(){
 let dir=tempfile::tempdir().unwrap();let db=dir.path().join("state.sqlite");let sql=rusqlite::Connection::open(&db).unwrap();sql.execute_batch(include_str!("fixtures/v6.sql")).unwrap();
 sql.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO workspaces(id,name,purpose,definition_digest) VALUES ('old','old','retain','digest'); INSERT INTO workspace_definitions(workspace_id,digest,name,purpose) VALUES ('old','digest','old','retain'); INSERT INTO scoped_interactions(id,scope_id,ordinal,input_json,execution_json,lifecycle,outcome,conversation_json,response_json,finalized_at) VALUES ('evidence','scope',1,'\"input\"','{}','settled','completed','[]','{}','now'); INSERT INTO workspace_queues(workspace_id) VALUES ('old');").unwrap();drop(sql);
 assert_eq!(invoke(&db,vec![json!({"op":"database_init"})])[0]["result"]["schema_version"],13);
 let result=invoke(&db,vec![json!({"op":"interaction_get","interaction_id":"evidence"}),json!({"op":"database_export_goals","limit":100})]);assert_eq!(result[0]["result"]["interaction"]["input"],"input");assert_eq!(result[1]["result"]["entries"],json!([]));
 let sql=rusqlite::Connection::open(db).unwrap();assert_eq!(sql.query_row("SELECT purpose FROM workspaces WHERE id='old'",[],|r|r.get::<_,String>(0)).unwrap(),"retain");assert_eq!(sql.query_row("SELECT count(*) FROM workspace_queues",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn status_inspects_without_creating_or_changing_storage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.sqlite");
    assert_eq!(invoke(&path, vec![json!({"op":"database_status"})])[0]["result"]["exists"], false);
    assert!(!path.exists());
    invoke(&path, vec![json!({"op":"database_init","create_only":true})]);
    let before = std::fs::read(&path).unwrap();
    assert_eq!(invoke(&path, vec![json!({"op":"database_status"})])[0]["result"]["exists"], true);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let missing_parent = dir.path().join("absent/state.sqlite");
    assert_eq!(invoke(&missing_parent, vec![json!({"op":"database_status"})])[0]["result"]["exists"], false);
    assert!(!missing_parent.parent().unwrap().exists());
    let invalid = dir.path().join("invalid.sqlite");
    std::fs::write(&invalid, b"not a database").unwrap();
    assert!(invoke(&invalid, vec![json!({"op":"database_status"})])[0].get("code").is_some());
    assert_eq!(std::fs::read(&invalid).unwrap(), b"not a database");
    let dangling = dir.path().join("dangling.sqlite");
    std::os::unix::fs::symlink(dir.path().join("nonexistent"), &dangling).unwrap();
    assert!(invoke(&dangling, vec![json!({"op":"database_status"})])[0].get("code").is_some());
    assert!(!dir.path().join("nonexistent").exists());
}
