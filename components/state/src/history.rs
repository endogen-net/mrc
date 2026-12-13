//! Historical evidence, not replay policy.
use crate::{contract::{Operation, Settlement}, error::{Error, Result}};
use mrc_reporting::sqlite::{Connection,OptionalExtension};use rusqlite::{params};
use serde_json::{Value,json};
pub const SCHEMA: &str = r#"
CREATE TABLE scoped_interactions (
 id TEXT PRIMARY KEY NOT NULL, scope_id TEXT, ordinal INTEGER,
 input_json TEXT NOT NULL, execution_json TEXT NOT NULL,
 lifecycle TEXT NOT NULL DEFAULT 'pending', outcome TEXT, conversation_json TEXT, response_json TEXT,
 legacy_json TEXT, created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), finalized_at TEXT,
 CHECK ((scope_id IS NULL AND ordinal IS NULL) OR (scope_id IS NOT NULL AND ordinal>0)), UNIQUE(scope_id,ordinal)
);
INSERT INTO scoped_interactions(id,scope_id,ordinal,input_json,execution_json,lifecycle,outcome,conversation_json,response_json,legacy_json,created_at,finalized_at)
 SELECT i.id,i.workspace_id,i.ordinal,i.input_json,i.execution_json,i.lifecycle,i.outcome,c.data_json,i.response_json,
 json_object('admission_id',i.admission_id,'context_head',i.context_head,'context_mode',i.context_mode,'input_origin',i.input_origin,
 'original_input_ref',json(i.original_input_ref_json),'disposition',i.disposition,'recovery',CASE WHEN i.recovery_json IS NULL THEN NULL ELSE json(i.recovery_json) END),
 i.created_at,i.finalized_at FROM interactions i LEFT JOIN retained_workspace_conversations c ON c.id=i.id;
PRAGMA user_version=5;
"#;
pub const RECEIPTS_SCHEMA: &str = r#"
ALTER TABLE scoped_interactions ADD COLUMN evidence_json TEXT NOT NULL DEFAULT '[]';
PRAGMA user_version=6;
"#;
pub const NOTE_SCHEMA:&str="ALTER TABLE scoped_interactions ADD COLUMN history_note TEXT;";
pub const ACTOR_SCHEMA:&str = r#"
ALTER TABLE scoped_interactions ADD COLUMN actor_json TEXT NOT NULL DEFAULT '{"kind":"user"}';
CREATE INDEX interaction_actor ON scoped_interactions(actor_json,scope_id,ordinal);
"#;
// State orders retained interactions by scope. Host owns live run admission.
const HISTORY_HEAD: &str = "SELECT COALESCE(MAX(ordinal),0) FROM scoped_interactions WHERE scope_id=?1";
const SELECT:&str="SELECT id,scope_id,ordinal,input_json,execution_json,lifecycle,outcome,conversation_json,response_json,legacy_json,created_at,finalized_at,evidence_json,actor_json,history_note FROM scoped_interactions";
// Select receipts out at the storage boundary, rather than loading and then
// discarding potentially large blobs in Context. All other retained fields
// remain unchanged; false is an explicit transfer choice, not deletion.
fn read_select(include_evidence:bool)->String {
    if include_evidence { SELECT.to_owned() }
    else { SELECT.replace("evidence_json,actor_json", "'[]',actor_json") }
}
// Storage-owned transfer projection, not model replay. Keep user messages and
// countable markers for omitted developer/reasoning items. Context still owns
// Run-response interpretation and validates the terminal answer. JSON filtering
// happens inside SQLite so tool/continuation bodies never enter the response.
fn history_select(include_evidence:bool,projection:mrc_wire_session::state::HistoryProjection)->String {
    use mrc_wire_session::state::HistoryProjection;
    let select=read_select(include_evidence);
    if projection==HistoryProjection::Full {return select;}
    let conversation=r#"CASE WHEN json_type(conversation_json)='array' THEN
        (SELECT json_group_array(json(item)) FROM
            (SELECT CASE
                WHEN json_extract(value,'$.kind')='reasoning' THEN '{"kind":"reasoning","content":null}'
                WHEN json_extract(value,'$.kind')='message' AND json_extract(value,'$.role')='developer'
                    THEN '{"kind":"message","role":"developer","content":null}'
                ELSE value END AS item
             FROM json_each(conversation_json)
             WHERE (json_extract(value,'$.kind')='message' AND json_extract(value,'$.role')!='assistant')
                OR json_extract(value,'$.kind')='reasoning'
             ORDER BY key)) ELSE conversation_json END"#;
    // Earlier Run texts duplicate intermediate assistant evidence. Transfer only
    // the last text, retaining all validation metadata. Do not repair malformed
    // text arrays into a valid terminal answer by dropping invalid elements.
    let response=r#"CASE WHEN json_type(response_json,'$.summary.texts')='array'
        AND json_array_length(response_json,'$.summary.texts')>0
        AND NOT EXISTS(SELECT 1 FROM json_each(response_json,'$.summary.texts') WHERE type!='text')
        THEN json_set(response_json,'$.summary.texts',
            json_array(json_extract(response_json,'$.summary.texts[#-1]')))
        ELSE response_json END"#;
    select.replace("execution_json", "'null'").replace("conversation_json",conversation)
        .replace("response_json",response)
}
fn value(row:&rusqlite::Row<'_>,index:usize)->rusqlite::Result<Value> {
    let text:Option<String>=row.get(index)?;
    match text {
        None=>Ok(Value::Null),
        Some(text)=>serde_json::from_str(&text).map_err(|e|rusqlite::Error::FromSqlConversionFailure(index,rusqlite::types::Type::Text,Box::new(e)))
    }
}
fn entry(r:&rusqlite::Row<'_>)->rusqlite::Result<Value> {
    let value=json!({"id":r.get::<_,String>(0)?,"scope_id":r.get::<_,Option<String>>(1)?,"ordinal":r.get::<_,Option<i64>>(2)?,
        "input":value(r,3)?,"execution":value(r,4)?,"lifecycle":r.get::<_,String>(5)?,"outcome":r.get::<_,Option<String>>(6)?,
        "conversation":value(r,7)?,"response":value(r,8)?,"legacy":value(r,9)?,"created_at":r.get::<_,String>(10)?,"finalized_at":r.get::<_,Option<String>>(11)?,"evidence":value(r,12)?,"actor":value(r,13)?,"history_note":r.get::<_,Option<String>>(14)?});
    let record=mrc_wire_session::state::interaction_result(json!({"interaction":value.clone()})).map_err(|e| rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,Box::new(e)))?;
    Ok(serde_json::to_value(record.interaction).expect("interaction shape"))
}
fn get(db:&Connection,id:&str,scope:Option<&str>,include_evidence:bool)->Result<Value> {
    db.query_row(&format!("{} WHERE id=?1 AND (?2 IS NULL OR scope_id=?2)",read_select(include_evidence)),params![id,scope],entry).optional()?.ok_or_else(||Error::new("not_found","interaction not found"))
}
fn settle(db:&Connection,id:&str,scope:Option<&str>,settlement:&Settlement)->Result<()> {
    let record=get(db,id,scope,true)?;
    if record["lifecycle"]!="pending" {return Err(Error::new("conflict","interaction is already settled"));}
    if !record["conversation"].is_null() && record["conversation"]!=serde_json::to_value(&settlement.conversation).expect("content") {
        return Err(Error::new("conflict","settlement cannot replace received conversation"));
    }
    let outcome=serde_json::to_value(&settlement.outcome).expect("outcome serialization");
    db.execute("UPDATE scoped_interactions SET lifecycle='settled',outcome=?2,conversation_json=?3,response_json=?4,history_note=?5,finalized_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
        params![id,outcome.as_str(),serde_json::to_string(&settlement.conversation).expect("content serialization"),settlement.response.to_string(),settlement.history_note])?;
    Ok(())
}
pub fn execute(db:&Connection,operation:Operation,trace:mrc_discovery_protocol::TraceId)->Result<Value> {
    match operation {
        Operation::InteractionRecord{actor,scope_id,expected_history_head,input,execution,settlement}=>{
            let ordinal:Option<i64>=if let Some(scope)=&scope_id {
                let head: i64 = db.query_row(HISTORY_HEAD, [scope], |r| r.get(0))?;
                if Some(head) != expected_history_head {
                    return Err(Error::new("conflict", "prepared history head is stale"));
                }
                Some(head+1)
            }else{None};
            let id=uuid::Uuid::new_v4().to_string();
            db.execute("INSERT INTO scoped_interactions(id,scope_id,ordinal,input_json,execution_json,trace_id,actor_json) VALUES (?1,?2,?3,?4,?5,?6,?7)",params![id,scope_id,ordinal,input.to_string(),execution.to_string(),trace.to_string(),serde_json::to_string(&actor).expect("actor")])?;
            if let Some(settlement)=settlement {settle(db,&id,scope_id.as_deref(),&settlement)?;}
            Ok(json!({"interaction":get(db,&id,scope_id.as_deref(),true)?}))
        }
        Operation::InteractionAppend{interaction_id,scope_id,expected_conversation_count,expected_evidence_count,conversation,evidence,completion}=>{
            let record=get(db,&interaction_id,scope_id.as_deref(),true)?;
            if record["lifecycle"]!="pending" {return Err(Error::new("conflict","interaction is already settled"));}
            let mut stored=record["conversation"].as_array().cloned().unwrap_or_default();
            let mut retained=record["evidence"].as_array().cloned().expect("stored evidence array");
            if stored.len()!=expected_conversation_count || retained.len()!=expected_evidence_count {
                return Err(Error::new("conflict","interaction receipt counts changed"));
            }
            stored.extend(conversation.into_iter().map(|v|serde_json::to_value(v).expect("content")));
            retained.extend(evidence.into_iter().map(|v|serde_json::to_value(v).expect("evidence")));
            // The transport bound applies to the receipt, not accumulated storage.
            // Reads remain bounded independently; evidence can be omitted explicitly.
            let mut updated=record;
            updated["conversation"]=json!(stored); updated["evidence"]=json!(retained);
            let note=completion.as_ref().and_then(|c|c.history_note.clone());
            if let Some(completion)=completion {
                updated["lifecycle"]=json!("settled");
                updated["outcome"]=serde_json::to_value(completion.outcome).expect("outcome");
                updated["response"]=completion.response;
            }
            db.execute("UPDATE scoped_interactions SET conversation_json=?2,evidence_json=?3,lifecycle=?4,outcome=?5,response_json=?6,history_note=?7,finalized_at=CASE WHEN ?4='settled' THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') ELSE NULL END WHERE id=?1",
                params![interaction_id,updated["conversation"].to_string(),updated["evidence"].to_string(),updated["lifecycle"].as_str(),updated["outcome"].as_str(),if updated["lifecycle"]=="settled" {Some(updated["response"].to_string())}else{None},note])?;
            Ok(json!({"receipt":{"interaction_id":interaction_id,"conversation_count":stored.len(),"evidence_count":retained.len(),"lifecycle":updated["lifecycle"]}}))
        }
        Operation::InteractionGet{interaction_id,scope_id,include_evidence,projection}=>{
            // Apply the same transfer projection as a page read, before loading retained blobs.
            let sql=format!("{} WHERE id=?1 AND (?2 IS NULL OR scope_id=?2)",history_select(include_evidence,projection));
            let record=db.query_row(&sql,params![interaction_id,scope_id],entry)
                .optional()?.ok_or_else(||Error::new("not_found","interaction not found"))?;
            let mut value=json!({"interaction":record});
            if !projection.is_full(){value["projection"]=json!(projection);}
            Ok(value)
        },
        Operation::InteractionRecover{trace_id,scope_id}=>{
            // A scoped trace should identify at most one interaction; reject ambiguity.
            let mut query=db.prepare("SELECT id FROM scoped_interactions WHERE trace_id=?1 AND scope_id=?2 LIMIT 2")?;
            let ids=query.query_map(params![trace_id.to_string(),scope_id],|r|r.get::<_,String>(0))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
            if ids.len()>1 {return Err(Error::new("conflict","multiple interactions for recovery trace"));}
            if let Some(id)=ids.first() {
                // Preserve original conversation, receipts and any already-confirmed settlement.
                db.execute("UPDATE scoped_interactions SET lifecycle='settled',outcome='unknown',conversation_json=coalesce(conversation_json,'[]'),response_json=coalesce(response_json,?2),finalized_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1 AND lifecycle='pending'",params![id,json!({"recovery":{"reason":"completion_unconfirmed","previous_trace_id":trace_id}}).to_string()])?;
            }
            Ok(json!({"trace_id":trace_id,"scope_id":scope_id,"interaction_id":ids.first()}))
        }
        Operation::InteractionSettle{interaction_id,scope_id,settlement}=>{
            settle(db,&interaction_id,scope_id.as_deref(),&settlement)?;
            Ok(json!({"interaction":get(db,&interaction_id,scope_id.as_deref(),true)?}))
        }
        Operation::HistoryIndex { actor, scope_id, after_ordinal, through_ordinal, offset } => {
            let last: i64 = db.query_row(HISTORY_HEAD, [&scope_id], |r| r.get(0))?;
            // Keep the requested lower bound for empty intervals.
            let actor = actor.map(|a| serde_json::to_string(&a).expect("actor"));
            let through = through_ordinal.unwrap_or(last.max(after_ordinal));
            if through > last.max(after_ordinal) { return Err(Error::invalid("upper bound exceeds recorded history")); }
            let count: i64 = db.query_row("SELECT COUNT(*) FROM scoped_interactions WHERE scope_id=?1 AND ordinal>?2 AND ordinal<=?3 AND (?4 IS NULL OR actor_json=?4)", params![scope_id, after_ordinal, through, actor], |r| r.get(0))?;
            let entry = if let Some(offset) = offset {
                let offset = i64::try_from(offset).map_err(|_| Error::invalid("page offset too large"))?;
                db.query_row("SELECT id,ordinal FROM scoped_interactions WHERE scope_id=?1 AND ordinal>?2 AND ordinal<=?3 AND (?5 IS NULL OR actor_json=?5) ORDER BY ordinal LIMIT 1 OFFSET ?4", params![scope_id, after_ordinal, through, offset, actor], |r| Ok(json!({"id":r.get::<_,String>(0)?,"ordinal":r.get::<_,i64>(1)?}))).optional()?
            } else { None };
            Ok(json!({"scope_id":scope_id,"after_ordinal":after_ordinal,"through_ordinal":through,"count":count,"entry":entry}))
        }
        Operation::HistoryRead{actor,scope_id,after_ordinal,through_ordinal,limit,include_evidence,projection}=>{
            let last:i64=db.query_row(HISTORY_HEAD,[&scope_id],|r|r.get(0))?;
            let actor = actor.map(|a| serde_json::to_string(&a).expect("actor"));
            let through=through_ordinal.unwrap_or(last);
            if through>last {return Err(Error::invalid("upper bound exceeds recorded history"));}
            let mut stmt=db.prepare(&format!("{} WHERE scope_id=?1 AND ordinal>?2 AND ordinal<=?3 AND (?5 IS NULL OR actor_json=?5) ORDER BY ordinal LIMIT ?4",history_select(include_evidence,projection)))?;
            let mut rows=Vec::new();
            let mut bytes=0;
            for row in stmt.query_map(params![scope_id,after_ordinal,through,limit as i64+1,actor],entry)? {
                let row=row?;
                bytes+=serde_json::to_vec(&row).expect("JSON record").len();
                if bytes>crate::session::MAX_RESPONSE-4096 {return Err(Error::new("response_limit","page exceeds response bound; use a smaller page"));}
                rows.push(row);
            }
            let more=rows.len()>limit; rows.truncate(limit);
            let next=if more {rows.last().map(|r|r["ordinal"].clone())}else{None};
            let mut result=json!({"scope_id":scope_id,"entries":rows,"through_ordinal":through,"next_after_ordinal":next});
            if !projection.is_full() {result["projection"]=json!(projection);}
            Ok(result)
        }
        Operation::TraceRead{trace_id,after_id,limit}=>{
            let mut stmt=db.prepare(&format!("{SELECT} WHERE trace_id=?1 AND (?2 IS NULL OR id>?2) ORDER BY id LIMIT ?3"))?;
            let mut entries=stmt.query_map(params![trace_id.to_string(),after_id,limit as i64+1],entry)?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
            let more=entries.len()>limit; entries.truncate(limit);
            let next=if more {entries.last().map(|e|e["id"].clone())}else{None};
            Ok(json!({"entries":entries,"next_after_id":next}))
        }
        _=>unreachable!("history operation"),
    }
}

pub const CURRENT_SCHEMA:&str=r#"CREATE TABLE scoped_interactions (
 id TEXT PRIMARY KEY NOT NULL, scope_id TEXT, ordinal INTEGER,
 actor_json TEXT NOT NULL DEFAULT '{"kind":"user"}',
 history_note TEXT, trace_id TEXT, evidence_json TEXT NOT NULL DEFAULT '[]', input_json TEXT NOT NULL, execution_json TEXT NOT NULL,
 lifecycle TEXT NOT NULL DEFAULT 'pending', outcome TEXT, conversation_json TEXT, response_json TEXT,
 legacy_json TEXT, created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), finalized_at TEXT,
 CHECK ((scope_id IS NULL AND ordinal IS NULL) OR (scope_id IS NOT NULL AND ordinal>0)), UNIQUE(scope_id,ordinal)
);
CREATE INDEX interaction_actor ON scoped_interactions(actor_json,scope_id,ordinal);
CREATE INDEX interaction_trace ON scoped_interactions(trace_id,id);
"#;

#[cfg(test)]
mod admission_tests {
    use super::{CURRENT_SCHEMA, HISTORY_HEAD};

    #[test]
    fn history_head_uses_the_scope_ordinal_index() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(CURRENT_SCHEMA).unwrap();
        let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {HISTORY_HEAD}")).unwrap();
        let plan: Vec<String> = stmt.query_map(["scope"], |r| r.get(3)).unwrap()
            .collect::<Result<_, _>>().unwrap();
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert!(plan[0].contains("SEARCH scoped_interactions USING COVERING INDEX"), "{plan:?}");
    }
}

#[cfg(test)]
mod recovery_tests {
 use super::*;
 #[test]
 fn recovery_preserves_partial_evidence_and_never_overwrites_confirmed_outcome() {
  let raw=mrc_reporting::sqlite::Connection::open_in_memory().unwrap();
  raw.execute_batch("CREATE TABLE scoped_interactions(id TEXT,scope_id TEXT,trace_id TEXT,lifecycle TEXT,outcome TEXT,conversation_json TEXT,response_json TEXT,finalized_at TEXT,evidence_json TEXT);").unwrap();
  let trace: mrc_discovery_protocol::TraceId="12345678-1234-4234-8234-123456789abc".parse().unwrap();
  raw.execute("INSERT INTO scoped_interactions VALUES('prior','scope',?1,'pending',NULL,'[1]',NULL,NULL,'[2]')",[trace.to_string()]).unwrap();
  let db=raw;
  let result=execute(&db,Operation::InteractionRecover{trace_id:trace,scope_id:"scope".into()},trace).unwrap();
  assert_eq!(result["interaction_id"],"prior");
  let data:(String,String,String)=db.query_row("SELECT outcome,conversation_json,evidence_json FROM scoped_interactions",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
  assert_eq!(data,("unknown".into(),"[1]".into(),"[2]".into()));
  db.execute("UPDATE scoped_interactions SET outcome='completed'",[]).unwrap();
  execute(&db,Operation::InteractionRecover{trace_id:trace,scope_id:"scope".into()},trace).unwrap();
  let outcome:String=db.query_row("SELECT outcome FROM scoped_interactions",[],|r|r.get(0)).unwrap();assert_eq!(outcome,"completed");
  let missing=execute(&db,Operation::InteractionRecover{trace_id:trace,scope_id:"other".into()},trace).unwrap();assert!(missing["interaction_id"].is_null());
 }
}
