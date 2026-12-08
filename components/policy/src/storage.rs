use crate::{contract::{Operation, Request}, error::{Error, Result}};
use mrc_reporting::sqlite::{Connection,OptionalExtension};use rusqlite::{OpenFlags,params};
use serde_json::{Value, json};
const APP: i64 = 0x4d524344;
const SCHEMA: &str = "
CREATE TABLE documents(id TEXT NOT NULL, revision INTEGER NOT NULL, title TEXT NOT NULL, content TEXT NOT NULL,
 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), PRIMARY KEY(id,revision));
PRAGMA application_id=1297236804;
PRAGMA user_version=2;";
fn document(db: &Connection, id: &str, revision: Option<i64>) -> Result<Value> {
    db.query_row("SELECT id,revision,title,content,created_at FROM documents WHERE id=?1 AND (?2 IS NULL OR revision=?2) ORDER BY revision DESC LIMIT 1", params![id,revision], |r| {
        let document=mrc_discovery_protocol::interfaces::policy::Document {document_id:r.get(0)?,revision:r.get(1)?,title:r.get(2)?,content:r.get(3)?,created_at:r.get(4)?};
        Ok(serde_json::to_value(document).expect("document shape"))
    }).optional()?.ok_or_else(Error::missing)
}
pub fn execute(request:Request,cancelled:&impl Fn()->bool)->Result<Value> {
    let database=serde_json::json!(request.database_path);
    execute_bound(request,cancelled).map_err(|mut error|{bind(&mut error,&database);error})
}
fn bind(error:&mut Error,database:&serde_json::Value) {
    error.facts.insert("database_path".into(),database.clone());
    for prior in &mut error.prior {bind(prior,database);}
}
fn execute_bound(request: Request, cancelled: &impl Fn() -> bool) -> Result<Value> {
    if cancelled() { return Err(Error::new("cancelled", "Shutdown requested before storage work")); }
    let init = matches!(request.operation, Operation::DatabaseInit {});
    let write = matches!(request.operation, Operation::DatabaseInit {} | Operation::DocumentPut { .. });
    let db = Connection::open_with_flags(&request.database_path, OpenFlags::SQLITE_OPEN_READ_WRITE | if init { OpenFlags::SQLITE_OPEN_CREATE } else { OpenFlags::empty() })?;
    let mut committed = false;
    let outcome = (|| {
        db.busy_timeout(std::time::Duration::from_millis(250))?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        db.execute_batch(if write { "BEGIN IMMEDIATE" } else { "BEGIN DEFERRED" })?;
        match operate(&db, request, cancelled) {
            Ok(result) => match db.execute_batch("COMMIT") {
                Ok(()) => { committed = true; Ok(result) }
                Err(error) if db.is_autocommit() => {
                    let mut failure=Error::from(error).phase("commit");failure.code="transaction_unconfirmed";failure.uncertain=true;
                    failure.effects=Some(json!({"transaction":"unconfirmed"}));Err(failure)
                }
                Err(error) => rollback(&db, Error::from(error).phase("commit")),
            },
            Err(error) => rollback(&db, error),
        }
    })();
    if let Err((connection,native))=db.close() {
        drop(connection);let mut failure=Error::from(native).phase("close");failure.code="database_close_failed";failure.uncertain=true;
        failure.effects=Some(json!({"transaction":if committed {"committed"}else{"unconfirmed"},"close":"unconfirmed"}));
        if let Err(prior)=outcome {failure.prior.push(prior);}return Err(failure);
    }
    outcome
}
fn rollback(db:&Connection,mut error:Error)->Result<Value> {
    if db.is_autocommit(){error.effects.get_or_insert_with(||json!({}))["transaction"]=json!("not_active");return Err(error);}
    match db.execute_batch("ROLLBACK") {
        Ok(())=>{error.effects.get_or_insert_with(||json!({}))["transaction"]=json!("rolled_back");Err(error)},
        Err(native)=>{let mut failure=Error::from(native).phase("rollback");failure.code="rollback_unconfirmed";failure.uncertain=true;failure.effects=Some(json!({"transaction":"unconfirmed"}));failure.prior.push(error);Err(failure)},
    }
}

fn operate(tx: &Connection, request: Request, cancelled: &impl Fn() -> bool) -> Result<Value> {
    let init = matches!(request.operation, Operation::DatabaseInit {});
    let app: i64 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if init && app == 0 && version == 0 {
        let objects: i64 = tx.query_row("SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'", [], |r| r.get(0))?;
        if objects != 0 { return Err(Error::new("unsupported_database", "database is not empty")); }
        tx.execute_batch(SCHEMA)?;
    } else if init && app == APP && version == 1 {
        tx.execute_batch("PRAGMA user_version=2;")?;
    } else if app != APP || version != 2 { return Err(Error::new("unsupported_database", "incompatible Policy database")); }
    let result = match request.operation {
        Operation::DatabaseInit {} => json!({"format":"mrc-policy","schema_version":2}),
        Operation::DocumentPut { document_id, expected_revision, title, content } => {
            let current: i64 = tx.query_row("SELECT COALESCE(MAX(revision),0) FROM documents WHERE id=?1", [&document_id], |r| r.get(0))?;
            if current != expected_revision { return Err(Error::new("conflict", "document revision changed")); }
            let next = current.checked_add(1).ok_or_else(|| Error::new("response_limit", "Document revision bound reached"))?;
            tx.execute("INSERT INTO documents(id,revision,title,content) VALUES (?1,?2,?3,?4)", params![document_id,next,title,content])?;
            json!({"document":document(&tx,&document_id,Some(next))?})
        }
        Operation::DocumentGet { document_id, revision } => json!({"document":document(&tx,&document_id,revision)?}),
        Operation::DocumentList { after_id, limit } => {
            let mut stmt = tx.prepare("SELECT id,MAX(revision) FROM documents WHERE (?1 IS NULL OR id>?1) GROUP BY id ORDER BY id LIMIT ?2")?;
            let mut rows = stmt.query_map(params![after_id,limit as i64+1], |r| Ok(json!({"document_id":r.get::<_,String>(0)?,"revision":r.get::<_,i64>(1)?})))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
            let more=rows.len()>limit; rows.truncate(limit);
            let next=if more { rows.last().map(|r|r["document_id"].clone()) } else {None};
            json!({"documents":rows,"next_after_id":next})
        }

    };
    crate::session::bounded(&result)?;
    if cancelled() { return Err(Error::new("cancelled", "operation rolled back for shutdown")); }
    Ok(result)
}
