use crate::{contract::{Operation,Request},error::{Error,Result}};
use mrc_reporting::sqlite::{Connection};use rusqlite::{OpenFlags};
use serde_json::{Value,json};
const APPLICATION_ID:i64=0x4d524347;
fn check_format(db: &Connection) -> Result<()> {
    let app: i64 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if app != APPLICATION_ID || version != 13 {
        return Err(Error::new(
            "unsupported_database",
            "database is not an initialized compatible mrc-goal database",
        ));
    }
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
    let init=matches!(request.operation,Operation::DatabaseInit{..});
    let write=!matches!(request.operation,Operation::GoalPathList{..}|Operation::GoalPathGet{..}|Operation::GoalGet{..}|Operation::GoalList{..}|Operation::GoalListDirectory{..}|Operation::DefaultGet{});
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
        // Explicit initialization upgrades the supported preceding formats.
        // Reads never migrate, and the surrounding transaction preserves all data.
        if app == APPLICATION_ID && version == 10 {
            tx.execute_batch("ALTER TABLE goals RENAME COLUMN purpose TO instructions; PRAGMA user_version=11;")?;
        }
        if app == APPLICATION_ID && matches!(version,10|11) {
            tx.execute_batch("ALTER TABLE goals ADD COLUMN inline_tool_profiles TEXT NOT NULL DEFAULT '[]'; PRAGMA user_version=12;")?;
        }
        if app == APPLICATION_ID && matches!(version,10..=12) {
            tx.execute_batch("ALTER TABLE goals ADD COLUMN policies TEXT NOT NULL DEFAULT '[]'; PRAGMA user_version=13;")?;
        }
        if !empty {check_format(tx)?;}
        if empty {tx.execute_batch(crate::goals::SCHEMA)?;tx.execute_batch(crate::paths::SCHEMA)?;}
        tx.execute_batch("PRAGMA application_id=1297236807; PRAGMA user_version=13;")?;
        check_format(tx)?;
        if cancelled() { return Err(Error::new("cancelled", "initialization rolled back for shutdown")); }
        return Ok(json!({"format":"mrc-goal","schema_version":13}));
    }
    check_format(tx)?;
    let result=crate::goals::execute(tx,request.operation)?;
    crate::session::bounded(&result)?;
    if cancelled() { return Err(Error::new("cancelled", "operation rolled back for shutdown")); }
    Ok(result)
}

