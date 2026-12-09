mod common;
use common::{database,invoke};
use serde_json::{Value,json};

fn page(db:&std::path::Path,after:u64,projection:&str)->Value {
    invoke(db,vec![json!({"op":"history_read","scope_id":"scope","after_ordinal":after,
        "through_ordinal":3,"limit":1,"include_evidence":false,"projection":projection})])[0]["result"].clone()
}
#[test]
fn conversation_transfer_is_compact_explicit_and_does_not_change_originals() {
    let (_dir,db)=database();
    let large="tool-body-".to_owned()+&"x".repeat(256*1024);
    let original=json!([
        {"kind":"message","role":"user","content":"prompt"},
        {"kind":"tool_call","call_id":"a","name":"test","arguments":large},
        {"kind":"tool_result","call_id":"a","result":large},
        {"kind":"continuation","provider":"test","data":large},
        {"kind":"message","role":"assistant","content":large},
        {"kind":"message","role":"developer","content":large},
        {"kind":"reasoning","content":large}
    ]);
    let response=json!({"run_id":"00000000000000000000000000000000","output_delivery":"not_attempted",
        "summary":{"version":1,"status":"final","texts":[large,"answer"],"turns":2,
            "tool_calls_completed":1,"error":null,"effects_uncertain":false}});
    let mut compact_response=response.clone();
    compact_response["summary"]["texts"]=json!(["answer"]);
    for head in 0..3 {
        let mut record=json!({"op":"interaction_record","scope_id":"scope","expected_history_head":head,
            "input":"prompt","execution":large});
        if head<2 {record["settlement"]=json!({"outcome":if head==0{"completed"}else{"failed"},"conversation":original,"response":response});}
        assert_eq!(invoke(&db,vec![record])[0]["protocol"],"mrc-component");
    }
    for after in 0..3 {
        let reduced=page(&db,after,"conversation_v1");
        let full=page(&db,after,"full");
        assert_eq!(reduced["projection"],"conversation_v1");
        assert!(full.get("projection").is_none());
        assert_eq!(reduced["through_ordinal"],full["through_ordinal"]);
        assert_eq!(reduced["next_after_ordinal"],full["next_after_ordinal"]);
        let entry=&reduced["entries"][0];
        let original_entry=&full["entries"][0];
        for key in ["id","scope_id","ordinal","actor","input","lifecycle","outcome","history_note","created_at","finalized_at"] {
            assert_eq!(entry[key],original_entry[key],"{key}");
        }
        assert!(entry["execution"].is_null());
        assert!(serde_json::to_vec(&reduced).unwrap().len()<4096);
        if after<2 {
            assert_eq!(entry["response"],compact_response);
            assert_eq!(original_entry["response"],response);
            assert_eq!(entry["conversation"],json!([
                {"kind":"message","role":"user","content":"prompt"},
                {"kind":"message","role":"developer","content":null},
                {"kind":"reasoning","content":null}
            ]));
            assert_eq!(original_entry["conversation"],original);
        }else {assert!(entry["conversation"].is_null());assert!(entry["response"].is_null());}
        let fetched=invoke(&db,vec![json!({"op":"interaction_get","interaction_id":entry["id"],"scope_id":"scope","include_evidence":false})]);
        assert_eq!(&fetched[0]["result"]["interaction"],original_entry);
    }
    let invalid=invoke(&db,vec![json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":1,"projection":"unknown"})]);
    assert_eq!(invalid[0]["code"],"invalid_request");
}

#[test]
fn compact_transfer_does_not_repair_invalid_terminal_text_arrays() {
    let (_dir,db)=database();
    for (head,texts) in [json!([null,"answer"]),json!([]),json!({"last":"answer"})].into_iter().enumerate() {
        let response=json!({"run_id":"00000000000000000000000000000000","output_delivery":"not_attempted",
            "summary":{"version":1,"status":"final","texts":texts,"turns":2,
                "tool_calls_completed":1,"error":null,"effects_uncertain":false}});
        let recorded=invoke(&db,vec![json!({"op":"interaction_record","scope_id":"scope","expected_history_head":head,
            "input":null,"execution":null,"settlement":{"outcome":"completed","conversation":[],"response":response}})]);
        assert!(recorded[0].get("result").is_some(),"{recorded:?}");
        let projected=invoke(&db,vec![json!({"op":"history_read","scope_id":"scope","after_ordinal":head,
            "limit":1,"projection":"conversation_v1","include_evidence":false})]);
        assert_eq!(projected[0]["result"]["entries"][0]["response"],response);
    }
}
