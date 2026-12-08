//! Understanding owns its store. Transactions include required result preparation.
use crate::{contract::{self, *}, error::{Error, Result, Effects, Publication, TransactionSettlement}};
use mrc_reporting::sqlite::{Connection,OptionalExtension};use rusqlite::{OpenFlags,params};
const APP: i64 = 0x4d524355;
const SCHEMA: &str = "
CREATE TABLE understandings(id TEXT PRIMARY KEY, scope_id TEXT NOT NULL, type TEXT NOT NULL CHECK(type='consolidation'), revision INTEGER NOT NULL,
 content TEXT NOT NULL, through_ordinal INTEGER NOT NULL, through_interaction_id TEXT,
 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')), UNIQUE(scope_id,type,revision));
CREATE TABLE current_understandings(scope_id TEXT NOT NULL,type TEXT NOT NULL,id TEXT NOT NULL REFERENCES understandings(id),PRIMARY KEY(scope_id,type));
PRAGMA application_id=1297236821; PRAGMA user_version=1;";
const SELECT: &str = "SELECT id,scope_id,type,revision,content,through_ordinal,through_interaction_id,created_at FROM understandings";
fn entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Record> {
    // Persisted data is another boundary; malformed owned records fail visibly.
    let id = Id::try_from(r.get::<_, String>(0)?).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let scope_id = Id::try_from(r.get::<_, String>(1)?).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let kind: String = r.get(2)?;
    let revision: i64 = r.get(3)?;
    let content = Content::try_from(r.get::<_, String>(4)?).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let ordinal = Revision::try_from(r.get::<_, i64>(5)?).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let boundary = r.get::<_, Option<String>>(6)?.map(Id::try_from).transpose().map_err(|_| rusqlite::Error::InvalidQuery)?;
    let created_at: String = r.get(7)?;
    if kind != "consolidation" || revision <= 0 || created_at.is_empty() || (ordinal.0 == 0) != boundary.is_none() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(Record { id, scope_id, understanding_type: UnderstandingType::Consolidation, revision, content,
        coverage: Coverage { through_ordinal: ordinal, through_interaction_id: boundary }, created_at })
}
fn current(db: &Connection, scope: &Id) -> Result<Option<Record>> {
    let id: Option<String> = db.query_row("SELECT id FROM current_understandings WHERE scope_id=?1 AND type='consolidation'", [&scope.0], |r| r.get(0)).optional()?;
    let Some(id) = id else { return Ok(None); };
    let record = db.query_row(&format!("{SELECT} WHERE id=?1"), [id], entry)?;
    if record.scope_id != *scope { return Err(Error::new("database_error", "invalid current understanding relationship")); }
    Ok(Some(record))
}

pub fn execute(request:Request,cancelled:&impl Fn()->bool)->Result<OperationResult> {
    let database=serde_json::json!(request.database_path);
    execute_bound(request,cancelled).map_err(|mut error|{bind(&mut error,&database);error})
}
fn bind(error:&mut Error,database:&serde_json::Value) {
    error.facts.insert("database_path".into(),database.clone());
    for prior in &mut error.prior {bind(prior,database);}
}
fn execute_bound(request: Request, cancelled: &impl Fn() -> bool) -> Result<OperationResult> {
    if cancelled() { return Err(Error::new("cancelled", "shutdown requested before storage work")); }
    let init = matches!(request.operation, Operation::DatabaseInit { .. });
    let write = matches!(request.operation, Operation::DatabaseInit { .. } | Operation::Publish { .. });
    let create_only = matches!(request.operation, Operation::DatabaseInit { create_only: true });
    if create_only {
        use std::os::unix::fs::OpenOptionsExt;
        // Atomic admission, including existing files, directories and dangling symlinks.
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600)
            .open(&request.database_path).map_err(|error| Error::new(
                if error.kind() == std::io::ErrorKind::AlreadyExists { "file_exists" } else { "database_error" },
                format!("Cannot create database at {}: {error}", request.database_path.display()),
            ).native(error).phase("create_database"))?;
    }
    let flags = if init && !create_only { OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE }
        else if write { OpenFlags::SQLITE_OPEN_READ_WRITE } else { OpenFlags::SQLITE_OPEN_READ_ONLY };
    let db = Connection::open_with_flags(&request.database_path, flags)?;
    let mut publication = None;
    let mut committed = false;
    let outcome = (|| {
        db.busy_timeout(std::time::Duration::from_millis(250))?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        db.execute_batch(if write { "BEGIN IMMEDIATE" } else { "BEGIN DEFERRED" })?;
        let result = operate(&db, request.operation, &mut publication).and_then(|result| {
            contract::bounded(&result)?;
            if cancelled() { return Err(Error::new("cancelled", "shutdown requested before commit")); }
            Ok(result)
        });
        match result {
            Ok(result) => match db.execute_batch("COMMIT") {
                Ok(()) => { committed = true; Ok(result) }
                Err(error) => {
                    // An active transaction can still be rolled back. If SQLite
                    // has ended it on a failed commit, do not invent its outcome.
                    if db.is_autocommit() {
                        {let mut failure=Error::from(error);failure.code="transaction_unconfirmed";failure.uncertain=true;failure.effects=Some(Effects {transaction:TransactionSettlement::Unconfirmed,publication:publication.clone()});Err(failure)}
                    } else { rollback(&db, error.into(), &publication) }
                }
            },
            Err(error) => rollback(&db, error, &publication),
        }
    })();
    // Close explicitly so required cleanup errors are not hidden by Drop.
    if let Err((connection, native)) = db.close() {
        drop(connection);let mut failure=Error::from(native);failure.code="database_close_failed";failure.uncertain=true;
        failure.effects=Some(Effects {transaction:if committed {TransactionSettlement::Committed}else{TransactionSettlement::Unconfirmed},publication});
        if let Err(prior)=outcome {failure.prior.push(prior);}return Err(failure);
    }
    outcome
}
fn rollback(db: &Connection, mut error: Error, publication: &Option<Publication>) -> Result<OperationResult> {
    if db.is_autocommit(){error.facts.insert("transaction_active".into(),serde_json::json!(false));return Err(error);}
    match db.execute_batch("ROLLBACK") {
        Ok(())=>{error.facts.insert("rollback_confirmed".into(),serde_json::json!(true));Err(error)},
        Err(native)=>{let mut failure=Error::from(native);failure.code="transaction_unconfirmed";failure.uncertain=true;
            failure.effects=Some(Effects {transaction:TransactionSettlement::Unconfirmed,publication:publication.clone()});failure.prior.push(error);Err(failure)}
    }
}
fn operate(db: &Connection, operation: Operation, publication: &mut Option<Publication>) -> Result<OperationResult> {
    let init = matches!(operation, Operation::DatabaseInit { .. });
    let app: i64 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if init && app == 0 && version == 0 {
        let objects: i64 = db.query_row("SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'", [], |r| r.get(0))?;
        if objects != 0 { return Err(Error::new("unsupported_database", "database is not empty")); }
        db.execute_batch(SCHEMA)?;
    } else if app != APP || version != 1 {
        return Err(Error::new("unsupported_database", "incompatible Understanding database"));
    }
    match operation {
        Operation::DatabaseInit { .. } => Ok(OperationResult::Init(InitResult { format: COMPONENT.into(), schema_version: 1 })),
        Operation::Publish { scope_id, understanding_type: UnderstandingType::Consolidation, expected_revision, content, coverage } => {
            let previous = current(db, &scope_id)?;
            let revision = previous.as_ref().map_or(0, |r| r.revision);
            if revision != expected_revision.0 { return Err(Error::new("conflict", "current understanding revision changed")); }
            if let Some(previous) = previous {
                let prior = previous.coverage;
                if prior.through_ordinal.0 > coverage.through_ordinal.0
                    || prior.through_ordinal.0 == coverage.through_ordinal.0 && prior.through_interaction_id != coverage.through_interaction_id {
                    return Err(Error::new("conflict", "coverage cannot regress or change an existing boundary"));
                }
            }
            let revision = revision.checked_add(1).ok_or_else(|| Error::new("revision_limit", "revision bound reached"))?;
            let id = Id(uuid::Uuid::new_v4().to_string());
            *publication = Some(Publication { understanding_id: id.clone(), revision: Revision(revision) });
            db.execute("INSERT INTO understandings(id,scope_id,type,revision,content,through_ordinal,through_interaction_id) VALUES (?1,?2,'consolidation',?3,?4,?5,?6)",
                params![id.0, scope_id.0, revision, content.0, coverage.through_ordinal.0, coverage.through_interaction_id.map(|id| id.0)])?;
            db.execute("INSERT INTO current_understandings(scope_id,type,id) VALUES (?1,'consolidation',?2) ON CONFLICT(scope_id,type) DO UPDATE SET id=excluded.id", params![scope_id.0, id.0])?;
            let understanding = current(db, &scope_id)?.ok_or_else(|| Error::new("database_error", "published current understanding is missing"))?;
            Ok(OperationResult::Record(RecordResult { understanding }))
        }
        Operation::Current { scope_id, understanding_type: UnderstandingType::Consolidation } =>
            Ok(OperationResult::Current(CurrentResult { understanding: current(db, &scope_id)? })),
        Operation::Get { understanding_id } => {
            let understanding = db.query_row(&format!("{SELECT} WHERE id=?1"), [understanding_id.0], entry).optional()?.ok_or_else(Error::missing)?;
            Ok(OperationResult::Record(RecordResult { understanding }))
        }
        Operation::List { scope_id, understanding_type: UnderstandingType::Consolidation, after_revision, limit } => {
            let mut stmt = db.prepare(&format!("{SELECT} WHERE scope_id=?1 AND type='consolidation' AND revision>?2 ORDER BY revision LIMIT ?3"))?;
            let mut rows = Vec::new();
            let mut bytes = 0;
            let mut more = false;
            for row in stmt.query_map(params![scope_id.0, after_revision.0, limit.0 as i64 + 1], entry)? {
                let row = row?;
                if rows.len() == limit.0 { more = true; break; }
                bytes += serde_json::to_vec(&row).expect("owned record serialization").len();
                if bytes > MAX_RESPONSE - 4096 { return Err(Error::new("response_limit", "page exceeds response bound; request a smaller page")); }
                rows.push(row);
            }
            let next_after_revision = if more { rows.last().map(|r| Revision(r.revision)) } else { None };
            Ok(OperationResult::List(ListResult { understandings: rows, next_after_revision }))
        }
    }
}
