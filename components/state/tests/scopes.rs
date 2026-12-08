mod common;
use common::{database,invoke};
use serde_json::json;

#[test]
fn scopes_are_state_generated_and_history_remains_independent() {
    let (_dir,db)=database();
    let before=std::fs::read(&db).unwrap();
    let allocated=invoke(&db,vec![json!({"op":"scope_create"}),json!({"op":"scope_create"})]);
    let scope=allocated[0]["result"]["scope_id"].as_str().unwrap();
    let other=allocated[1]["result"]["scope_id"].as_str().unwrap();
    let id=uuid::Uuid::parse_str(scope).unwrap();
    assert_eq!(id.get_version_num(),4);
    assert_ne!(scope,other);
    assert_eq!(std::fs::read(&db).unwrap(),before);
    let empty=invoke(&db,vec![json!({"op":"history_read","scope_id":scope,"after_ordinal":0,"limit":16})]);
    assert_eq!(empty[0]["result"]["through_ordinal"],0);
    assert!(empty[0]["result"]["entries"].as_array().unwrap().is_empty());
    // Scope allocation is not required for existing caller-supplied history keys.
    for scope in [scope,"existing-opaque-scope"] {
        for head in 0..2 {
            let result=invoke(&db,vec![json!({"op":"interaction_record","scope_id":scope,
                "expected_history_head":head,"input":"prompt","execution":{},
                "settlement":{"outcome":"completed","response":null,"conversation":[]}})]);
            assert_eq!(result[0]["result"]["interaction"]["ordinal"],head+1);
        }
        let history=invoke(&db,vec![json!({"op":"history_read","scope_id":scope,"after_ordinal":0,"limit":16})]);
        assert_eq!(history[0]["result"]["through_ordinal"],2);
        assert_eq!(history[0]["result"]["entries"].as_array().unwrap().len(),2);
    }
    let result=invoke(&db,vec![json!({"op":"history_read","scope_id":other,"after_ordinal":0,"limit":16})]);
    assert_eq!(result[0]["result"]["through_ordinal"],0);
    assert_eq!(invoke(&db,vec![json!({"op":"scope_create","scope_id":"caller-choice"})])[0]["code"],"invalid_request");
}
