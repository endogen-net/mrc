mod common;
use common::{database,invoke};
use serde_json::{Value,json};
fn publish(revision:i64,through:i64)->Value {json!({"scope_id":"scope","understanding_type":"consolidation","expected_revision":revision,"content":format!("understanding {revision}"),"coverage":{"through_ordinal":through,"through_interaction_id":if through==0 {None}else{Some(format!("interaction-{through}"))}}})}
#[test]
fn publication_is_atomic_revisioned_and_scope_specific() {
    let (_dir,db)=database();
    assert!(invoke(&db,"current",json!({"scope_id":"scope","understanding_type":"consolidation"}))["result"]["understanding"].is_null());
    let first=invoke(&db,"publish",publish(0,2))["result"]["understanding"].clone();
    assert_eq!(first["revision"],1);
    let second=invoke(&db,"publish",publish(1,3));assert_eq!(second["result"]["understanding"]["revision"],2);
    assert_eq!(invoke(&db,"publish",publish(1,4))["code"],"conflict");
    assert_eq!(invoke(&db,"publish",publish(2,1))["code"],"conflict");
    assert_eq!(invoke(&db,"current",json!({"scope_id":"scope","understanding_type":"consolidation"}))["result"]["understanding"],second["result"]["understanding"]);
    assert_eq!(invoke(&db,"get",json!({"understanding_id":first["id"]}))["result"]["understanding"],first);
    assert!(invoke(&db,"current",json!({"scope_id":"other","understanding_type":"consolidation"}))["result"]["understanding"].is_null());
    assert_eq!(invoke(&db,"list",json!({"scope_id":"scope","understanding_type":"consolidation","after_revision":0,"limit":1}))["result"]["next_after_revision"],1);
}
#[test]
fn malformed_coverage_and_unknown_types_are_rejected() {
    let (_dir,db)=database();
    let mut bad=publish(0,1);bad["coverage"]["through_interaction_id"]=Value::Null;
    assert_eq!(invoke(&db,"publish",bad)["code"],"invalid_request");
    let mut bad=publish(0,0);bad["understanding_type"]=json!("decision");
    assert_eq!(invoke(&db,"publish",bad)["code"],"invalid_request");
    assert_eq!(invoke(&db,"publish",publish(0,0))["protocol"],"mrc-component");
}
#[test]
fn failed_publication_preserves_pointer_and_does_not_leave_revision() {
    let (_dir,db)=database();
    let original=invoke(&db,"publish",publish(0,1))["result"]["understanding"].clone();
    let sql=rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER reject_current BEFORE UPDATE ON current_understandings BEGIN SELECT RAISE(ABORT,'reject'); END;").unwrap();
    assert_eq!(invoke(&db,"publish",publish(1,2))["outcome"],"failed");
    assert_eq!(invoke(&db,"current",json!({"scope_id":"scope","understanding_type":"consolidation"}))["result"]["understanding"],original);
    assert_eq!(invoke(&db,"list",json!({"scope_id":"scope","understanding_type":"consolidation","after_revision":0,"limit":10}))["result"]["understandings"].as_array().unwrap().len(),1);
}
#[test]
fn equal_coverage_keeps_boundary_and_all_revisions() {
    let (_dir, db) = database();
    let first = invoke(&db, "publish", publish(0, 2))["result"]["understanding"].clone();
    let mut inconsistent = publish(1, 2);
    inconsistent["coverage"]["through_interaction_id"] = json!("different-boundary");
    assert_eq!(invoke(&db, "publish", inconsistent)["code"], "conflict");
    assert_eq!(invoke(&db, "current", json!({"scope_id":"scope","understanding_type":"consolidation"}))["result"]["understanding"], first);
    assert_eq!(invoke(&db, "publish", publish(1, 2))["result"]["understanding"]["revision"], 2);
    let mut other = publish(0, 0);
    other["scope_id"] = json!("other");
    assert_eq!(invoke(&db, "publish", other)["result"]["understanding"]["revision"], 1);
    let rows = invoke(&db, "list", json!({"scope_id":"scope","understanding_type":"consolidation","after_revision":0,"limit":100}));
    assert_eq!(rows["result"]["understandings"].as_array().unwrap().len(), 2);
    assert!(rows["result"]["next_after_revision"].is_null());
    assert_eq!(invoke(&db, "get", json!({"understanding_id":first["id"]}))["result"]["understanding"], first);
}
#[test]
fn competing_publishers_have_one_winner_and_no_orphan_revision() {
    let (_dir, db) = database();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = (0..2).map(|_| {
        let db = db.clone(); let barrier = barrier.clone();
        std::thread::spawn(move || { barrier.wait(); invoke(&db, "publish", publish(0, 0)) })
    }).collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r["protocol"] == "mrc-component").count(), 1);
    assert_eq!(results.iter().filter(|r| r["code"] == "conflict").count(), 1);
    let rows = invoke(&db, "list", json!({"scope_id":"scope","understanding_type":"consolidation","after_revision":0,"limit":10}));
    assert_eq!(rows["result"]["understandings"].as_array().unwrap().len(), 1);
}
#[test]
fn revision_overflow_is_a_limit_not_a_wrapped_publication() {
    let (_dir, db) = database();
    invoke(&db, "publish", publish(0, 0));
    // Fault setup in Understanding's own test store only.
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute("UPDATE understandings SET revision=?1", [i64::MAX]).unwrap();
    let before = invoke(&db, "current", json!({"scope_id":"scope","understanding_type":"consolidation"}));
    let response = invoke(&db, "publish", publish(i64::MAX, 0));
    assert_eq!(response["outcome"], "limit"); assert_eq!(response["code"], "revision_limit");
    assert_eq!(invoke(&db, "current", json!({"scope_id":"scope","understanding_type":"consolidation"})), before);
}
#[test]
fn oversized_page_is_not_silently_truncated_and_smaller_pages_are_complete() {
    let (_dir, db) = database();
    let content = "x".repeat(512 * 1024);
    let mut ids = Vec::new();
    for revision in 0..32 {
        let mut request = publish(revision, 0); request["content"] = json!(content);
        let record = invoke(&db, "publish", request)["result"]["understanding"].clone();
        assert_eq!(record["content"], content); ids.push(record["id"].clone());
    }
    let response = invoke(&db, "list", json!({"scope_id":"scope","understanding_type":"consolidation","after_revision":0,"limit":1000}));
    assert_eq!(response["outcome"], "limit"); assert_eq!(response["code"], "response_limit");
    assert!(response.get("result").is_none());
    let mut actual = Vec::new(); let mut after = 0;
    loop {
        let page = invoke(&db, "list", json!({"scope_id":"scope","understanding_type":"consolidation","after_revision":after,"limit":10}));
        assert_eq!(page["protocol"], "mrc-component");
        for row in page["result"]["understandings"].as_array().unwrap() {
            assert_eq!(row["content"], content); actual.push(row["id"].clone());
        }
        match page["result"]["next_after_revision"].as_i64() { Some(next) => after = next, None => break }
    }
    assert_eq!(actual, ids);
    assert_eq!(invoke(&db, "current", json!({"scope_id":"scope","understanding_type":"consolidation"}))["result"]["understanding"]["revision"], 32);
    let mut too_large = publish(32, 0); too_large["content"] = json!(format!("{content}x"));
    assert_eq!(invoke(&db, "publish", too_large)["code"], "invalid_request");
}
