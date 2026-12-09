mod common;
use common::{database,invoke};
use serde_json::json;
#[test]
fn reusable_revisions_and_caller_owned_selection() {
    let (_dir,db)=database();
    for id in ["a","b"] {assert_eq!(invoke(&db,"document_put",json!({"document_id":id,"expected_revision":0,"title":id,"content":"original"}))["protocol"],"mrc-component");}
    assert_eq!(invoke(&db,"document_put",json!({"document_id":"a","expected_revision":1,"title":"a","content":"updated"}))["result"]["document"]["revision"],2);
    assert_eq!(invoke(&db,"document_put",json!({"document_id":"a","expected_revision":1,"title":"a","content":"bad"}))["code"],"conflict");
    assert_eq!(invoke(&db,"document_get",json!({"document_id":"a","revision":1}))["result"]["document"]["content"],"original");
    assert_eq!(invoke(&db,"document_get",json!({"document_id":"a"}))["result"]["document"]["content"],"updated");
    assert_eq!(invoke(&db,"document_get",json!({"document_id":"a","scope_id":"scope"}))["code"],"invalid_request");
    for operation in ["scope_select","scope_read"] {assert_eq!(invoke(&db,operation,json!({"scope_id":"scope"}))["code"],"invalid_request");}
    let page=invoke(&db,"document_list",json!({"limit":1}));
    assert_eq!(page["result"]["next_after_id"],"a");
    assert_eq!(invoke(&db,"document_list",json!({"limit":1,"after_id":"a"}))["result"]["documents"][0]["document_id"],"b");
}
#[test]
fn explicit_upgrade_preserves_documents_and_retained_obsolete_selection_data() {
    let (_dir,db)=database();
    invoke(&db,"document_put",json!({"document_id":"a","expected_revision":0,"title":"a","content":"keep"}));
    let sql=rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TABLE selections(scope_id TEXT); INSERT INTO selections VALUES ('old'); PRAGMA user_version=1;").unwrap();
    assert_eq!(invoke(&db,"document_get",json!({"document_id":"a"}))["code"],"unsupported_database");
    assert_eq!(invoke(&db,"database_init",json!({}))["result"]["schema_version"],2);
    assert_eq!(invoke(&db,"document_get",json!({"document_id":"a"}))["result"]["document"]["content"],"keep");
    assert_eq!(sql.query_row("SELECT count(*) FROM sqlite_schema WHERE name='selections'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(sql.query_row("SELECT scope_id FROM selections",[],|r|r.get::<_,String>(0)).unwrap(),"old");
}
#[test]
fn foreign_database_is_not_modified() {
    let dir=tempfile::tempdir().unwrap();let db=dir.path().join("foreign.sqlite");
    let sql=rusqlite::Connection::open(&db).unwrap();sql.execute_batch("CREATE TABLE foreign_records(value TEXT); INSERT INTO foreign_records VALUES ('keep');").unwrap();
    assert_eq!(invoke(&db,"database_init",json!({}))["code"],"unsupported_database");
    assert_eq!(sql.query_row("SELECT value FROM foreign_records",[],|r|r.get::<_,String>(0)).unwrap(),"keep");
}
