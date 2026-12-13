use mrc_wire_session::state::DATABASE_SCHEMA_VERSION;
use crate::{contract::{Operation,Request},error::{Error,Result}};
use mrc_reporting::sqlite::{Connection};use rusqlite::{OpenFlags};
use serde_json::{Value,json};
const APPLICATION_ID:i64=0x4d524353;
fn compatible_schema_version(db: &Connection) -> Result<i64> {
    let app: i64 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if app != APPLICATION_ID || (version != 12 && version != i64::from(DATABASE_SCHEMA_VERSION)) {
        return Err(Error::new(
            "unsupported_database",
            "database is not an initialized compatible mrc-state database",
        ));
    }
    Ok(version)
}

// v12 and v13 have identical interaction rows. Remove the old scope lock
// inside the same write transaction that advances the database version.
pub(crate) fn finish_history_schema(db: &Connection) -> Result<()> {
    db.execute_batch(&format!(
        "DROP INDEX IF EXISTS scope_pending; PRAGMA user_version={};",
        DATABASE_SCHEMA_VERSION
    ))?;
    Ok(())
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
    if matches!(request.operation, Operation::DatabaseStatus {}) {
        return database_status(&request.database_path, request.busy_timeout_ms);
    }
    let init = matches!(request.operation, Operation::DatabaseInit { .. });
    let write = match &request.operation {
        Operation::InteractionCalls{..}|Operation::InteractionInspect{..}|Operation::InteractionRead{..}|Operation::HistoryWindow{..}|Operation::HistoryList{..}|Operation::TraceList{..}|Operation::DatabaseExportQueues{..}|Operation::DatabaseExportGoals{..}|Operation::DatabaseExportRuntimes{..}|Operation::TraceRead{..}|Operation::InteractionGet{..}|Operation::HistoryRead{..}|Operation::HistoryIndex{..}=>false,
        _=>true,
    };
    let create_only = matches!(request.operation, Operation::DatabaseInit { create_only: true });
    if create_only {
        use std::os::unix::fs::OpenOptionsExt;
        // O_EXCL is the authoritative admission check, including dangling symlinks.
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600)
            .open(&request.database_path).map_err(|error| Error::new(
                if error.kind() == std::io::ErrorKind::AlreadyExists { "file_exists" } else { "database_error" },
                format!("Cannot create database at {}: {error}", request.database_path),
            ).native(error).phase("create_database"))?;
    }
    let db = Connection::open_with_flags(&request.database_path, OpenFlags::SQLITE_OPEN_READ_WRITE | if init && !create_only { OpenFlags::SQLITE_OPEN_CREATE } else { OpenFlags::empty() })?;
    let mut committed = false;
    let outcome = (|| {
        db.busy_timeout(std::time::Duration::from_millis(u64::from(request.busy_timeout_ms)))?;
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
    let init = matches!(request.operation, Operation::DatabaseInit { .. });
    if init {
        let app: i64 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let objects: i64 = tx.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )?;
        let empty = app == 0 && version == 0 && objects == 0;
        if !empty && (app != APPLICATION_ID || !(1..=i64::from(DATABASE_SCHEMA_VERSION)).contains(&version)) {
            return Err(Error::new(
                "unsupported_database",
                "database is not a compatible mrc-state database",
            ));
        }
        if version==7 {return Err(Error::new("unsupported_database","version-7 runtime registry requires explicit export and database_migrate"));}
        if empty {
            tx.execute_batch(crate::history::CURRENT_SCHEMA)?;
        } else if version<7 {
            if version==1 {tx.execute_batch(crate::migrations::HISTORY)?;}
            if version<3 {tx.execute_batch(crate::migrations::CHECKPOINTS)?;}
            if version<5 {tx.execute_batch(crate::history::SCHEMA)?;}
            if version<6 {tx.execute_batch(crate::history::RECEIPTS_SCHEMA)?;}
            tx.execute_batch("ALTER TABLE scoped_interactions ADD COLUMN trace_id TEXT; CREATE INDEX interaction_trace ON scoped_interactions(trace_id,id);")?;
        }
        if !empty && version < 11 { tx.execute_batch(crate::history::ACTOR_SCHEMA)?; }
        if !empty && version < 12 {tx.execute_batch(crate::history::NOTE_SCHEMA)?;}
        tx.execute_batch("PRAGMA application_id=1297236819;")?;
        finish_history_schema(tx)?;
        if cancelled() { return Err(Error::new("cancelled", "initialization rolled back for shutdown")); }
        return Ok(json!({"format":"mrc-state","schema_version":DATABASE_SCHEMA_VERSION}));
    }
    if !matches!(request.operation,Operation::DatabaseExportRuntimes {}|Operation::DatabaseMigrate{..}|Operation::DatabaseExportGoals{..}|Operation::DatabaseExportQueues{..}) {
        let version = compatible_schema_version(tx)?;
        if version == 12 && matches!(request.operation, Operation::InteractionRecord { .. }) {
            finish_history_schema(tx)?;
        }
    }
    let trace=request.trace_id;
    let result = match request.operation {
        Operation::InteractionCalls{query}=>crate::calls::select(tx,trace,query)?,
        Operation::ScopeCreate {}=>json!({"scope_id":uuid::Uuid::new_v4().to_string()}),
        operation @ (Operation::InteractionInspect { .. } | Operation::InteractionRead { .. } | Operation::HistoryWindow { .. } | Operation::HistoryList { .. } | Operation::TraceList { .. }) => crate::history_read::execute(tx, operation)?,
        Operation::DatabaseExportRuntimes {}=>crate::runtime_migration::export(tx)?,
        Operation::DatabaseMigrate {runtime_references}=>crate::runtime_migration::migrate(tx,runtime_references)?,
        Operation::DatabaseExportQueues {after_goal,limit}=>crate::legacy_queues::export(tx,after_goal,limit)?,
        operation @ (Operation::InteractionRecover { .. } | Operation::InteractionRecord { .. } | Operation::InteractionSettle { .. }
        | Operation::InteractionAppend { .. } | Operation::HistoryIndex { .. } | Operation::HistoryRead { .. }
        | Operation::InteractionGet { .. } | Operation::TraceRead { .. }) => crate::history::execute(tx, operation,trace)?,
        Operation::DatabaseInit { .. } | Operation::DatabaseStatus {} => unreachable!(),
        Operation::DatabaseExportGoals{after_id,limit}=>crate::legacy_goals::export(tx,after_id,limit)?,
    };
    crate::session::bounded(&result)?;
    if cancelled() { return Err(Error::new("cancelled", "operation rolled back for shutdown")); }
    Ok(result)
}

// Read-only inspection stays on State's host; an existing invalid file is not usable storage.
fn database_status(path: &str, busy_timeout_ms: u32) -> Result<Value> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(json!({"exists":false})),
        Err(error) => return Err(Error::new("database_error", format!("Cannot inspect database at {path}: {error}")).native(error).phase("inspect_database")),
        Ok(_) => {},
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let result = db.busy_timeout(std::time::Duration::from_millis(u64::from(busy_timeout_ms)))
        .map_err(Error::from).and_then(|()| compatible_schema_version(&db));
    if let Err((connection, native)) = db.close() {
        drop(connection);
        let mut failure=Error::from(native);failure.code="database_close_failed";if let Err(prior)=result{failure.prior.push(prior);}return Err(failure);
    }
    result?;
    Ok(json!({"exists":true}))
}
