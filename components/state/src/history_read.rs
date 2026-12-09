//! Lightweight history discovery and exact, bounded JSON-field reads.
//! Only State knows storage columns. All queries share the caller's read transaction.
use crate::{contract::Operation, error::{Error, Result}};
use mrc_reporting::sqlite::{Connection, OptionalExtension};
use mrc_wire_session::state as wire;
use mrc_discovery_protocol::validation::Validate;
use rusqlite::params;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use base64::{Engine, engine::general_purpose::STANDARD};

fn column(field: wire::InteractionField) -> &'static str {
    use wire::InteractionField::*;
    match field { Input=>"input_json", Execution=>"execution_json", Conversation=>"conversation_json", Response=>"response_json", Evidence=>"evidence_json", Legacy=>"legacy_json" }
}
// SQL NULL is the public JSON null value. CAST makes offsets and sizes bytes, not characters.
fn bytes(field: wire::InteractionField) -> String {
    format!("coalesce(CAST({} AS BLOB),x'6e756c6c')", column(field))
}
fn selection() -> String {
    let sizes=wire::INTERACTION_FIELDS.map(|f|format!("length({})",bytes(f))).join(",");
    format!("SELECT id,scope_id,ordinal,actor_json,trace_id,lifecycle,outcome,created_at,finalized_at,{sizes},history_note FROM scoped_interactions")
}
fn summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<wire::InteractionSummary> {
    let json=json!({"id":row.get::<_,String>(0)?,"scope_id":row.get::<_,Option<String>>(1)?,
        "ordinal":row.get::<_,Option<i64>>(2)?,"actor":serde_json::from_str::<Value>(&row.get::<_,String>(3)?).map_err(conversion)?,
        "trace_id":row.get::<_,Option<String>>(4)?,"lifecycle":row.get::<_,String>(5)?,"outcome":row.get::<_,Option<String>>(6)?,
        "created_at":row.get::<_,String>(7)?,"finalized_at":row.get::<_,Option<String>>(8)?,
        "history_note":row.get::<_,Option<String>>(9+wire::INTERACTION_FIELDS.len())?,
        "version":"0".repeat(64),"fields":wire::INTERACTION_FIELDS.into_iter().enumerate().map(|(i,field)| {
            Ok(wire::InteractionFieldSize {field,total_bytes:u64::try_from(row.get::<_,i64>(i+9)?).map_err(conversion)?})
        }).collect::<rusqlite::Result<Vec<_>>>()?});
    let mut summary:wire::InteractionSummary=serde_json::from_value(json).map_err(conversion)?;
    summary.validate().map_err(conversion)?;
    // Not a content checksum. State's writes keep input/execution/legacy immutable,
    // append conversation/evidence (nonempty appends increase byte lengths), and settle
    // once. Null-to-array transitions change lengths; settlement changes lifecycle.
    // Hash those revision facts, not the potentially huge payload. If writes ever allow
    // replacing existing content, that operation must also extend this version contract.
    summary.version=format!("{:x}",Sha256::digest(serde_json::to_vec(&summary).expect("summary serialization")));
    Ok(summary)
}
fn conversion(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,Box::new(error))
}
fn inspect(db: &Connection, id: &str, scope: Option<&str>) -> Result<wire::InteractionSummary> {
    db.query_row(&format!("{} WHERE id=?1 AND (?2 IS NULL OR scope_id=?2)",selection()),params![id,scope],summary)
        .optional()?.ok_or_else(||Error::new("not_found","interaction not found"))
}
pub fn execute(db: &Connection, operation: Operation) -> Result<Value> {
    match operation {
        Operation::InteractionInspect {interaction_id,scope_id} => Ok(json!({"interaction":inspect(db,&interaction_id,scope_id.as_deref())?})),
        Operation::InteractionRead {interaction_id,scope_id,field,expected_version,offset,max_bytes} => {
            let summary=inspect(db,&interaction_id,scope_id.as_deref())?;
            if summary.version!=expected_version { return Err(Error::new("conflict","interaction changed; inspect again before restarting field reads")); }
            let total=summary.fields.iter().find(|s|s.field==field).expect("all fields").total_bytes;
            if offset>total { return Err(Error::invalid("offset exceeds field length")); }
            let data:Vec<u8>=db.query_row(&format!("SELECT substr({},?2,?3) FROM scoped_interactions WHERE id=?1",bytes(field)),
                params![interaction_id,offset as i64+1,max_bytes as i64],|r|r.get(0))?;
            let next=offset+data.len() as u64;
            Ok(json!(wire::InteractionChunk { interaction_id,scope_id:summary.scope_id,field,version:expected_version,
                offset,next_offset:next,total_bytes:total,data_base64:STANDARD.encode(data),eof:next==total }))
        },
        Operation::HistoryWindow {scope_id,after_ordinal,recent,notes} => {
            let after=after_ordinal as u64;
            let head:i64=db.query_row("SELECT coalesce(max(ordinal),0) FROM scoped_interactions WHERE scope_id=?1",[&scope_id],|row|row.get(0))?;
            let head=u64::try_from(head).map_err(|_|Error::invalid("negative history head"))?;
            if head < after {return Err(Error::invalid("consolidation boundary exceeds State history"));}
            let recent_after=after.max(head.saturating_sub(recent));
            let notes_after=after.max(recent_after.saturating_sub(notes));
            let mut query=db.prepare("SELECT ordinal,id,history_note,outcome FROM scoped_interactions
                WHERE scope_id=?1 AND ordinal>?2 AND ordinal<=?3 ORDER BY ordinal")?;
            let notes=query.query_map(params![scope_id,notes_after as i64,recent_after as i64],|row|Ok(wire::HistoryNote{
                ordinal:row.get::<_,i64>(0)? as u64,id:row.get(1)?,history_note:row.get(2)?,outcome:row.get(3)?,
            }))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
            Ok(json!(wire::HistoryWindowResult {scope_id,through_ordinal:head,recent_after,notes}))
        },
        Operation::HistoryList {scope_id,after_ordinal,through_ordinal,limit,actor} => {
            let last:i64=db.query_row("SELECT coalesce(max(ordinal),0) FROM scoped_interactions WHERE scope_id=?1",[&scope_id],|r|r.get(0))?;
            let through=through_ordinal.unwrap_or(last.max(after_ordinal));
            if through>last.max(after_ordinal) { return Err(Error::invalid("upper bound exceeds recorded history")); }
            let actor=actor.map(|a|serde_json::to_string(&a).expect("actor"));
            let mut stmt=db.prepare(&format!("{} WHERE scope_id=?1 AND ordinal>?2 AND ordinal<=?3 AND (?4 IS NULL OR actor_json=?4) ORDER BY ordinal LIMIT ?5",selection()))?;
            let mut entries=stmt.query_map(params![scope_id,after_ordinal,through,actor,limit as i64+1],summary)?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
            let more=entries.len()>limit; entries.truncate(limit);
            let next=if more {entries.last().and_then(|e|e.ordinal)} else {None};
            Ok(json!(wire::HistoryListResult {scope_id,through_ordinal:through,entries,next_after_ordinal:next}))
        },
        Operation::TraceList {trace_id,after_id,limit} => {
            let mut stmt=db.prepare(&format!("{} WHERE trace_id=?1 AND (?2 IS NULL OR id>?2) ORDER BY id LIMIT ?3",selection()))?;
            let mut entries=stmt.query_map(params![trace_id.to_string(),after_id,limit as i64+1],summary)?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
            let more=entries.len()>limit; entries.truncate(limit);
            let next=if more {entries.last().map(|e|e.id.clone())} else {None};
            Ok(json!(wire::Page {entries,next_after_id:next}))
        },
        _=>unreachable!("bounded history read operation"),
    }
}
