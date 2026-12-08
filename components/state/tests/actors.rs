mod common;
use common::*;
use serde_json::{json, Value};

fn record(actor:Value, head:i64)->Value {
    json!({"op":"interaction_record","actor":actor,"scope_id":"scope","expected_history_head":head,"input":"prompt","execution":{"marker":"unchanged"},"settlement":{"outcome":"completed","conversation":[],"response":"answer"}})
}
#[test]
fn provenance_is_immutable_and_history_filters_keep_original_ordinals() {
    let (_dir,db)=database();
    let user=json!({"kind":"user"});let agent=json!({"kind":"model","id":"wizard"});
    let results=invoke(&db,vec![record(user.clone(),0),record(agent.clone(),1),record(user.clone(),2)]);
    for (i,r) in results.iter().enumerate() {assert_eq!(r["result"]["interaction"]["actor"],if i==1 {agent.clone()} else {user.clone()});}
    let mut page=json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":1,"actor":user});
    let first=invoke(&db,vec![page.clone()])[0].clone();
    assert_eq!(first["result"]["entries"][0]["ordinal"],1);
    assert_eq!(first["result"]["next_after_ordinal"],1);
    page["after_ordinal"]=json!(1);page["include_evidence"]=json!(false);
    let second=invoke(&db,vec![page])[0].clone();
    assert_eq!(second["result"]["entries"][0]["ordinal"],3);
    assert_eq!(second["result"]["entries"][0]["evidence"],json!([]));
    assert_eq!(second["result"]["next_after_ordinal"],Value::Null);
    let index=invoke(&db,vec![json!({"op":"history_index","scope_id":"scope","after_ordinal":0,"actor":agent,"offset":0})])[0].clone();
    assert_eq!(index["result"]["count"],1);assert_eq!(index["result"]["entry"]["ordinal"],2);
    let all=invoke(&db,vec![json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":100})])[0].clone();
    assert_eq!(all["result"]["entries"].as_array().unwrap().len(),3);
    let mut bad=record(json!({"kind":"model","id":""}),3);
    assert_eq!(invoke(&db,vec![bad.clone()])[0]["code"],"invalid_request");
    bad["actor"]=Value::Null;assert_eq!(invoke(&db,vec![bad])[0]["code"],"invalid_request");
}
#[test]
fn explicit_v10_upgrade_backfills_every_row_without_changing_existing_columns() {
    let (_dir,db)=database();
    invoke(&db,vec![record(json!({"kind":"user"}),0),json!({"op":"interaction_record","input":{"standalone":true},"execution":{}})]);
    let sql=rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("ALTER TABLE scoped_interactions DROP COLUMN history_note; DROP INDEX interaction_actor; ALTER TABLE scoped_interactions DROP COLUMN actor_json; PRAGMA user_version=10;").unwrap();
    fn rows(sql:&rusqlite::Connection)->Vec<Vec<rusqlite::types::Value>> {
        let mut stmt=sql.prepare("SELECT * FROM scoped_interactions ORDER BY id").unwrap();let n=stmt.column_count();
        stmt.query_map([],|r|(0..n).map(|i|r.get(i)).collect()).unwrap().map(Result::unwrap).collect()
    }
    let before=rows(&sql);drop(sql);
    assert_eq!(invoke(&db,vec![json!({"op":"database_init"})])[0]["result"]["schema_version"],13);
    let sql=rusqlite::Connection::open(&db).unwrap();
    let after=rows(&sql);assert_eq!(before.len(),after.len());
    for (before,after) in before.iter().zip(after.iter()) {assert_eq!(before,&after[..before.len()]);assert_eq!(after.last().unwrap(),&rusqlite::types::Value::Null);assert_eq!(&after[before.len()],&rusqlite::types::Value::Text("{\"kind\":\"user\"}".into()));}
    assert_eq!(invoke(&db,vec![json!({"op":"database_init"})])[0]["result"]["schema_version"],13);
    let agent=json!({"kind":"model","id":"delegated-worker"});
    let recorded=invoke(&db,vec![record(agent.clone(),1)])[0]["result"]["interaction"].clone();
    invoke(&db,vec![json!({"op":"database_init"})]);
    assert_eq!(invoke(&db,vec![json!({"op":"interaction_get","interaction_id":recorded["id"]})])[0]["result"]["interaction"]["actor"],agent);
}
