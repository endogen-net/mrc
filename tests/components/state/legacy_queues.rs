mod common;
use common::{database,invoke};use serde_json::json;
#[test]
fn fresh_state_has_no_work_management_tables_or_queue_api(){
 let (_d,db)=database();let sql=rusqlite::Connection::open(&db).unwrap();assert_eq!(sql.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('goal_queues','goal_queue_items','workspace_queues','queue_items')",[],|r|r.get::<_,i64>(0)).unwrap(),0);drop(sql);
 assert_eq!(invoke(&db,vec![json!({"op":"queue_storage","goal":"id","action":{"kind":"read","limit":1}})])[0]["code"],"invalid_request");
 assert_eq!(invoke(&db,vec![json!({"op":"database_export_queues","limit":100})])[0]["result"]["queues"],json!([]));
}
