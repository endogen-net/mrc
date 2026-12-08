mod common;
use common::{database,invoke};
use serde_json::{Value,json};
fn record(scope:Option<&str>)->Value {json!({"op":"interaction_record","scope_id":scope,"expected_history_head":scope.map(|_|0),"input":"prompt","execution":{"reasoning_collection":"enabled"}})}
fn settlement()->Value {json!({"outcome":"completed","response":{"text":"reply"},"conversation":[
    {"kind":"message","role":"user","content":"prompt"},
    {"kind":"reasoning","content":"exposed summary"},
    {"kind":"tool_call","call_id":"call-1","name":"exec","arguments":{"command":"echo hi"}},
    {"kind":"tool_result","call_id":"call-1","result":{"excerpt":"hi","artifact_id":"artifact-1"}},
    {"kind":"continuation","provider":"example","data":{"opaque":"value"}},
    {"kind":"message","role":"assistant","content":"reply"}
]})}
#[test]
fn faithful_ordered_content_and_single_settlement() {
    let (_dir,db)=database();
    let row=invoke(&db,vec![record(Some("scope"))])[0]["result"]["interaction"].clone();
    assert_eq!(row["ordinal"],1);assert_eq!(row["lifecycle"],"pending");
    let op=json!({"op":"interaction_settle","interaction_id":row["id"],"scope_id":"scope","settlement":settlement()});
    let result=invoke(&db,vec![op.clone(),op,json!({"op":"interaction_get","interaction_id":row["id"]})]);
    assert_eq!(result[0]["result"]["interaction"]["conversation"],settlement()["conversation"]);
    assert_eq!(result[1]["code"],"conflict");
    assert_eq!(result[2]["result"],result[0]["result"]);
}
#[test]
fn unscoped_records_do_not_form_a_shared_conversation() {
    let (_dir,db)=database();
    let mut first=record(Some("a"));first["settlement"]=settlement();
    let mut second=record(Some("a"));second["expected_history_head"]=json!(1);
    let rows=invoke(&db,vec![record(None),record(None),first,record(Some("b")),second]);
    assert!(rows[0]["result"]["interaction"]["scope_id"].is_null());
    assert!(rows[0]["result"]["interaction"]["ordinal"].is_null());
    assert_ne!(rows[0]["result"]["interaction"]["id"],rows[1]["result"]["interaction"]["id"]);
    assert_eq!(rows[4]["result"]["interaction"]["ordinal"],2);
    let read=invoke(&db,vec![json!({"op":"history_read","scope_id":"a","after_ordinal":0,"limit":1})]);
    assert_eq!(read[0]["result"]["through_ordinal"],2);
    assert_eq!(read[0]["result"]["next_after_ordinal"],1);
    let read=invoke(&db,vec![json!({"op":"history_read","scope_id":"a","after_ordinal":1,"through_ordinal":2,"limit":1}),json!({"op":"interaction_get","interaction_id":rows[2]["result"]["interaction"]["id"],"scope_id":"b"})]);
    assert_eq!(read[0]["result"]["entries"].as_array().unwrap().len(),1);
    assert_eq!(read[1]["code"],"not_found");
}
#[test]
fn optional_reasoning_and_incomplete_tool_exchanges_remain_evidence() {
    let (_dir,db)=database();
    let mut op=record(Some("scope"));
    op["settlement"]=json!({"outcome":"cancelled","response":null,"conversation":[{"kind":"tool_call","call_id":"call","name":"exec","arguments":{}}]});
    let row=invoke(&db,vec![op])[0]["result"]["interaction"].clone();
    assert_eq!(row["outcome"],"cancelled");assert_eq!(row["conversation"].as_array().unwrap().len(),1);
    assert_eq!(row["conversation"][0]["kind"],"tool_call");
}
#[test]
fn missing_fields_invalid_scope_and_unknown_content_fail_before_writes() {
    let (_dir,db)=database();
    let mut missing=record(Some("scope"));missing.as_object_mut().unwrap().remove("execution");
    let mut bad=record(Some("scope"));bad["settlement"]=settlement();bad["settlement"]["conversation"][0].as_object_mut().unwrap().remove("content");
    let rows=invoke(&db,vec![missing,bad,record(Some("")),json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":100})]);
    for row in &rows[..3] {assert_eq!(row["code"],"invalid_request");}
    assert_eq!(rows[3]["result"]["entries"],json!([]));
}
#[test]
fn record_and_settlement_roll_back_together_on_sql_failure() {
    let (_dir,db)=database();
    let sql=rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER reject_settlement BEFORE UPDATE ON scoped_interactions BEGIN SELECT RAISE(ABORT,'reject'); END;").unwrap();
    let mut op=record(Some("scope"));op["settlement"]=settlement();
    assert_eq!(invoke(&db,vec![op])[0]["outcome"],"failed");
    let rows=invoke(&db,vec![json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":10})]);
    assert_eq!(rows[0]["result"]["entries"],json!([]));
}

#[test]
fn run_sized_nested_evidence_round_trips_without_repeating_prior_history() {
    let (_dir,db)=database();
    // A synthetic <32 MiB Run envelope plus its new conversation projection.
    // This exercises State's executable protocol, not a live model.
    let text="x".repeat(15*1024*1024);
    let continuation=json!({"version":1,"provider":"openai_responses","output":[
        {"type":"message","id":"reply","role":"assistant","content":[{"type":"output_text","text":text}]}]});
    let response=json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"status":"completed","result":{
        "history":[{"type":"message","message":{"role":"user","content":"prompt"}},
            {"type":"continuation","continuation":continuation}],"texts":[text]}});
    let conversation=json!([
        {"kind":"message","role":"user","content":"prompt"},
        {"kind":"message","role":"developer","content":"current execution location"},
        {"kind":"continuation","provider":"openai_responses","data":continuation}]);
    let mut op=record(Some("scope"));
    op["settlement"]=json!({"outcome":"completed","response":response,"conversation":conversation});
    let row=invoke(&db,vec![op])[0]["result"]["interaction"].clone();
    assert_eq!(row["response"],response);
    assert_eq!(row["conversation"],conversation);
    let fetched=invoke(&db,vec![json!({"op":"interaction_get","interaction_id":row["id"]})]);
    assert_eq!(fetched[0]["result"]["interaction"],row);
    let page=invoke(&db,vec![json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":1})]);
    assert_eq!(page[0]["result"]["entries"],json!([row]));
}

#[test]
fn append_receipts_are_durable_pending_and_atomic_with_settlement() {
    let (_dir,db)=database();
    let id=invoke(&db,vec![record(Some("scope"))])[0]["result"]["interaction"]["id"].clone();
    let conversation=json!([{"kind":"message","role":"user","content":"prompt"}]);
    let evidence=json!([{"source":"turn","data":{"product_valid":false,"stdout_bytes":10,"exit":1}}]);
    let append=json!({"op":"interaction_append","interaction_id":id,"scope_id":"scope","expected_conversation_count":0,"expected_evidence_count":0,"conversation":conversation,"evidence":evidence});
    let rows=invoke(&db,vec![append.clone(),append.clone(),json!({"op":"interaction_get","interaction_id":id})]);
    assert_eq!(rows[0]["result"]["receipt"]["conversation_count"],1);
    assert_eq!(rows[1]["code"],"conflict");
    let row=&rows[2]["result"]["interaction"];
    assert_eq!(row["lifecycle"],"pending");assert_eq!(row["conversation"],conversation);assert_eq!(row["evidence"],evidence);
    let finish=json!({"op":"interaction_append","interaction_id":id,"expected_conversation_count":1,"expected_evidence_count":1,"conversation":[],"evidence":[],"completion":{"outcome":"failed","response":{"actual":"failure"}}});
    let sql=rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER reject_receipt BEFORE UPDATE ON scoped_interactions BEGIN SELECT RAISE(ABORT,'reject'); END;").unwrap();
    let rows=invoke(&db,vec![finish.clone(),json!({"op":"interaction_get","interaction_id":id})]);
    assert_eq!(rows[0]["code"],"conflict");assert_eq!(rows[1]["result"]["interaction"]["lifecycle"],"pending");
    sql.execute_batch("DROP TRIGGER reject_receipt;").unwrap();drop(sql);
    let rows=invoke(&db,vec![finish.clone(),finish,json!({"op":"interaction_get","interaction_id":id})]);
    assert_eq!(rows[0]["result"]["receipt"]["lifecycle"],"settled");assert_eq!(rows[1]["code"],"conflict");
    assert_eq!(rows[2]["result"]["interaction"]["conversation"],conversation);assert_eq!(rows[2]["result"]["interaction"]["evidence"],evidence);
    let mut missing=append;missing["evidence"][0].as_object_mut().unwrap().remove("data");
    assert_eq!(invoke(&db,vec![missing])[0]["code"],"invalid_request");
}


#[test]
fn history_can_omit_receipts_without_changing_retained_evidence_or_pagination() {
    let (_dir,db)=database();
    for head in 0..2 {
        let mut op=record(Some("scope"));op["expected_history_head"]=json!(head);
        let id=invoke(&db,vec![op])[0]["result"]["interaction"]["id"].clone();
        let receipt=json!({"op":"interaction_append","interaction_id":id,
            "expected_conversation_count":0,"expected_evidence_count":0,
            "conversation":settlement()["conversation"],
            "evidence":[{"source":"execute","data":{"capture":"x".repeat(1024*1024)}}],
            "completion":{"outcome":"completed","response":{"text":"reply"}}});
        assert!(invoke(&db,vec![receipt])[0].get("result").is_some());
    }
    let full=invoke(&db,vec![json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":1})])[0]["result"].clone();
    let read=json!({"op":"history_read","scope_id":"scope","after_ordinal":0,"limit":1,"include_evidence":false});
    let compact=invoke(&db,vec![read.clone()])[0]["result"].clone();
    let mut expected=full.clone();expected["entries"][0]["evidence"]=json!([]);
    assert_eq!(compact,expected);
    assert_eq!(compact["next_after_ordinal"],1);assert_eq!(compact["through_ordinal"],2);
    let id=compact["entries"][0]["id"].clone();
    let rows=invoke(&db,vec![
        json!({"op":"interaction_get","interaction_id":id,"include_evidence":false}),
        json!({"op":"interaction_get","interaction_id":id}),
        json!({"op":"history_read","scope_id":"scope","after_ordinal":1,"through_ordinal":2,"limit":1,"include_evidence":false})]);
    assert_eq!(rows[0]["result"]["interaction"],expected["entries"][0]);
    assert_eq!(rows[1]["result"]["interaction"],full["entries"][0]);
    assert!(rows[2]["result"]["next_after_ordinal"].is_null());
    assert_eq!(rows[2]["result"]["entries"][0]["ordinal"],2);
    assert_eq!(rows[2]["result"]["entries"][0]["evidence"],json!([]));
    let mut invalid=read;invalid["include_evidence"]=json!(null);
    assert_eq!(invoke(&db,vec![invalid])[0]["code"],"invalid_request");
}

#[test]
fn history_index_counts_and_locates_without_reading_payloads() {
    let (_dir, db) = database();
    let mut ids = Vec::new();
    for ordinal in 1..=4 {
        let mut op = record(Some("index-goal"));
        op["expected_history_head"] = json!(ordinal - 1);
        let result = invoke(&db, vec![op]);
        let id = result[0]["result"]["interaction"]["id"].clone();
        assert!(id.is_string(), "{result:?}");
        invoke(&db, vec![json!({"op":"interaction_settle","interaction_id":id,"scope_id":"index-goal","settlement":settlement()})]);
        ids.push(id);
    }
    // Simulate a gap and unreadable/large evidence: indexing must never decode it.
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute("DELETE FROM scoped_interactions WHERE scope_id='index-goal' AND ordinal=3", []).unwrap();
    connection.execute("UPDATE scoped_interactions SET input_json='not json',evidence_json='not json' WHERE scope_id='index-goal'", []).unwrap();
    let first = invoke(&db, vec![json!({"op":"history_index","scope_id":"index-goal","after_ordinal":1,"through_ordinal":null,"offset":null})]);
    let first = &first[0]["result"];
    assert_eq!(first["count"], 2);
    assert_eq!(first["through_ordinal"], 4);
    assert!(first["entry"].is_null());
    // A new exchange does not shift the previously pinned page positions.
    connection.execute("INSERT INTO scoped_interactions(id,scope_id,ordinal,input_json,execution_json) VALUES ('later','index-goal',5,'null','null')", []).unwrap();
    let pages = invoke(&db, vec![
        json!({"op":"history_index","scope_id":"index-goal","after_ordinal":1,"through_ordinal":4,"offset":0}),
        json!({"op":"history_index","scope_id":"index-goal","after_ordinal":1,"through_ordinal":4,"offset":1}),
        json!({"op":"history_index","scope_id":"index-goal","after_ordinal":1,"through_ordinal":4,"offset":2}),
        json!({"op":"history_index","scope_id":"empty","after_ordinal":0,"through_ordinal":null,"offset":null}),
    ]);
    assert_eq!(pages[0]["result"]["entry"]["ordinal"], 2);
    assert_eq!(pages[1]["result"]["entry"]["ordinal"], 4);
    assert_eq!(pages[1]["result"]["entry"]["id"], ids[3]);
    assert!(pages[2]["result"]["entry"].is_null());
    assert_eq!(pages[3]["result"]["count"], 0);
}

#[test]
fn interrupted_v12_history_allows_first_new_record_without_settling_its_predecessor() {
    let (_dir, db) = database();
    let scope = "scope";
    let old = invoke(&db, vec![record(Some(scope))])[0]["result"]["interaction"]["id"].clone();
    assert!(old.is_string());
    let partial = json!({"op":"interaction_append","scope_id":scope,"interaction_id":old,
        "expected_conversation_count":0,"expected_evidence_count":0,
        "conversation":[{"kind":"message","role":"user","content":"interrupted"}],
        "evidence":[{"source":"execute","data":{"started":true}}]});
    assert_eq!(invoke(&db, vec![partial])[0]["result"]["receipt"]["evidence_count"], 1);

    // Reproduce the on-disk v12 layout, including its partial unique index.
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE UNIQUE INDEX scope_pending ON scoped_interactions(scope_id)
        WHERE lifecycle='pending' AND scope_id IS NOT NULL; PRAGMA user_version=12;").unwrap();
    let version = || sql.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap();
    let get = |id: &Value| json!({"op":"interaction_get","scope_id":scope,"interaction_id":id});
    let reads = invoke(&db, vec![json!({"op":"database_status"}), get(&old),
        json!({"op":"history_index","scope_id":scope,"after_ordinal":0})]);
    assert_eq!(reads[0]["result"]["exists"], true);
    let before = &reads[1]["result"]["interaction"];
    assert_eq!(before["lifecycle"], "pending");
    assert_eq!(before["conversation"][0]["content"], "interrupted");
    assert_eq!(before["evidence"][0]["data"]["started"], true);
    let head = &reads[2]["result"]["through_ordinal"];
    assert_eq!(*head, 1);
    assert_eq!(version(), 12);

    // A stale caller does not advance either the history or the schema.
    assert_eq!(invoke(&db, vec![record(Some(scope))])[0]["code"], "conflict");
    assert_eq!(version(), 12);
    let mut next = record(Some(scope));
    next["input"] = json!("fresh prompt");
    next["expected_history_head"] = head.clone();
    let admitted = invoke(&db, vec![next.clone(), next, get(&old)]);
    let fresh = &admitted[0]["result"]["interaction"];
    assert_eq!(fresh["ordinal"], 2);
    assert_eq!(fresh["lifecycle"], "pending");
    assert_ne!(fresh["id"], old);
    assert_eq!(admitted[1]["code"], "conflict");
    assert_eq!(&admitted[2]["result"]["interaction"], before);
    assert_eq!(version(), 13);

    let finish = json!({"op":"interaction_settle","scope_id":scope,"interaction_id":fresh["id"],
        "settlement":{"outcome":"completed","conversation":[],"response":"fresh answer"}});
    let completed = invoke(&db, vec![finish, get(&old)]);
    let answer = &completed[0]["result"]["interaction"];
    assert_eq!(answer["response"], "fresh answer");
    assert_eq!(answer["lifecycle"], "settled");
    assert_eq!(&completed[1]["result"]["interaction"], before);

    // An explicit later receipt for the old ID can only update that interaction.
    let late = json!({"op":"interaction_append","scope_id":scope,"interaction_id":old,
        "expected_conversation_count":1,"expected_evidence_count":1,
        "conversation":[],"evidence":[{"source":"execute","data":{"late":true}}],
        "completion":{"outcome":"unknown","response":{"recovery":"owner exited"}}});
    let after = invoke(&db, vec![late, get(&fresh["id"]), get(&old)]);
    assert_eq!(after[0]["result"]["receipt"]["interaction_id"], old);
    assert_eq!(after[0]["result"]["receipt"]["evidence_count"], 2);
    assert_eq!(&after[1]["result"]["interaction"], answer);
    let late_record = &after[2]["result"]["interaction"];
    assert_eq!(late_record["outcome"], "unknown");
    assert_eq!(late_record["conversation"], before["conversation"]);
    assert_eq!(late_record["evidence"][0], before["evidence"][0]);
}

#[test]
fn accumulated_evidence_can_exceed_transport_bound_and_still_settle() {
    let (_dir,db)=database();
    let id=invoke(&db,vec![record(Some("scope"))])[0]["result"]["interaction"]["id"].as_str().unwrap().to_owned();
    // Seed a valid large retained record without sending an oversized request.
    // The public small append must not serialize it as a response or cap its storage.
    let sql=rusqlite::Connection::open(&db).unwrap();
    sql.execute("UPDATE scoped_interactions SET evidence_json=json_array(json_object('source','artifact','data',printf('%.*c',?1,'x'))) WHERE id=?2",
        rusqlite::params![mrc_discovery_protocol::interfaces::state::MAX_RESPONSE as i64,&id]).unwrap();
    drop(sql);
    let finish=json!({"op":"interaction_append","interaction_id":id,"expected_conversation_count":0,"expected_evidence_count":1,"conversation":[],"evidence":[{"source":"turn","data":{"new":true}}],"completion":{"outcome":"failed","response":{"reason":"fixture"}}});
    let result=invoke(&db,vec![finish]);
    assert_eq!(result[0]["result"]["receipt"]["lifecycle"],"settled","{result:?}");
    assert_eq!(result[0]["result"]["receipt"]["evidence_count"],2);
    let compact=invoke(&db,vec![json!({"op":"interaction_get","interaction_id":id,"include_evidence":false})]);
    assert_eq!(compact[0]["result"]["interaction"]["outcome"],"failed");
    assert_eq!(compact[0]["result"]["interaction"]["evidence"],json!([]));
    let full=invoke(&db,vec![json!({"op":"interaction_get","interaction_id":id})]);
    assert_eq!(full[0]["code"],"response_limit");
    let next=invoke(&db,vec![json!({"op":"interaction_record","scope_id":"scope","expected_history_head":1,"input":[],"execution":{}})]);
    assert_eq!(next[0]["result"]["interaction"]["ordinal"],2);
}
