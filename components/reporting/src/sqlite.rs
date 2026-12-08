//! Native SQLite evidence at the currently executing statement. This adapter
//! changes no transaction, retry, locking, publication or recovery policy and
//! returns native facts. Transaction rollback failures report through the explicit owner.
use rusqlite::{OpenFlags,Row,ToSql,types::{ToSqlOutput,Value as SqlValue,ValueRef}};
use serde_json::{json,Value,Map};
use std::{path::Path,sync::Arc};
use base64::Engine;
pub type Result<T> = std::result::Result<T,Failure>;
#[derive(Debug)]
pub struct Failure {pub native:rusqlite::Error,pub facts:Map<String,Value>}
impl std::fmt::Display for Failure {fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{self.native.fmt(f)}}
impl std::error::Error for Failure {fn source(&self)->Option<&(dyn std::error::Error+'static)>{Some(&self.native)}}
#[derive(Clone)] struct Context {phase:&'static str,statement:Option<String>,bindings:Vec<SqlValue>}
impl Context {
    fn failure(&self,native:rusqlite::Error)->Failure {
        let bindings:Vec<_>=self.bindings.iter().enumerate().map(|(index,value)|{
            let value=match value {SqlValue::Null=>json!({"type":"null"}),SqlValue::Integer(value)=>json!({"type":"integer","value":value}),SqlValue::Real(value)=>json!({"type":"real","value":value}),SqlValue::Text(value)=>json!({"type":"text","value":value}),SqlValue::Blob(value)=>json!({"type":"blob","base64":base64::engine::general_purpose::STANDARD.encode(value)})};
            json!({"index":index+1,"binding":value})
        }).collect();
        let mut facts=json!({"phase":self.phase,"bindings":bindings}).as_object().unwrap().clone();
        if let Some(statement)=&self.statement {facts.insert("statement".into(),json!(statement));}
        if let rusqlite::Error::SqliteFailure(code,message)=&native{facts.insert("sqlite_code".into(),json!(format!("{:?}",code.code)));facts.insert("sqlite_extended_code".into(),json!(code.extended_code));facts.insert("sqlite_message".into(),json!(message));}
        Failure{native,facts}
    }
}
fn context(phase:&'static str,statement:Option<&str>)->Context{Context{phase,statement:statement.map(str::to_owned),bindings:Vec::new()}}
fn owned(value:&dyn ToSql)->rusqlite::Result<SqlValue>{
    match value.to_sql()? {
        ToSqlOutput::Owned(value)=>Ok(value),
        ToSqlOutput::Borrowed(value)=>Ok(match value {ValueRef::Null=>SqlValue::Null,ValueRef::Integer(v)=>SqlValue::Integer(v),ValueRef::Real(v)=>SqlValue::Real(v),ValueRef::Text(v)=>SqlValue::Text(std::str::from_utf8(v).map_err(|e|rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?.to_owned()),ValueRef::Blob(v)=>SqlValue::Blob(v.to_vec())}),
        _=>Err(rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other("unsupported SQLite binding representation")))),
    }
}
/// Positional bindings used by the stores. Values are converted once and passed
/// unchanged to SQLite; no successful statements or previous values are kept.
pub trait Bindings {fn values(self)->rusqlite::Result<Vec<SqlValue>>;}
impl Bindings for [&(dyn ToSql+Send+Sync);0] {fn values(self)->rusqlite::Result<Vec<SqlValue>>{Ok(Vec::new())}}
impl Bindings for &[&dyn ToSql] {fn values(self)->rusqlite::Result<Vec<SqlValue>>{self.iter().map(|v|owned(*v)).collect()}}
macro_rules! arrays {($($n:literal)+)=>{$(impl<T:ToSql> Bindings for [T;$n]{fn values(self)->rusqlite::Result<Vec<SqlValue>>{self.iter().map(|v|owned(v)).collect()}})+}}
arrays!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32);
fn bound(phase:&'static str,sql:&str,params:impl Bindings)->Result<Context>{let mut ctx=context(phase,Some(sql));ctx.bindings=params.values().map_err(|error|ctx.failure(error))?;Ok(ctx)}
pub struct Connection(rusqlite::Connection,Option<crate::Context>);
impl Connection {
    pub fn open_in_memory()->Result<Self>{rusqlite::Connection::open_in_memory().map(|db|Self(db,None)).map_err(|error|context("open_memory",None).failure(error))}
    pub fn with_owner(mut self,context:crate::Context)->Self{self.1=Some(context);self}
    fn located(&self,mut error:Failure)->Failure{
        if self.1.is_some(){
            if let Some(Value::Array(bindings))=error.facts.get_mut("bindings"){
                for binding in bindings {
                    if let Some(value)=binding["binding"].get("value").and_then(Value::as_str){let n=value.len();binding["binding"]=json!({"type":"text","bytes":n,"content":"excluded by storage owner"});}
                    else if let Some(value)=binding["binding"].get("base64").and_then(Value::as_str){let n=value.len();binding["binding"]=json!({"type":"blob","encoded_bytes":n,"content":"excluded by storage owner"});}
                }
            }
        }
error.facts.insert("database_path".into(),json!(self.0.path()));error.facts.insert("autocommit".into(),json!(self.0.is_autocommit()));error}
    pub fn last_insert_rowid(&self)->i64{self.0.last_insert_rowid()}
    pub fn open_with_flags(path:impl AsRef<Path>,flags:OpenFlags)->Result<Self>{rusqlite::Connection::open_with_flags(path.as_ref(),flags).map(|db|Self(db,None)).map_err(|error|{let mut failure=context("open",None).failure(error);failure.facts.insert("open_flags".into(),json!(flags.bits()));failure.facts.insert("database_path".into(),json!(path.as_ref()));failure})}
    pub fn busy_timeout(&self,duration:std::time::Duration)->Result<()>{self.0.busy_timeout(duration).map_err(|error|{let mut failure=context("busy_timeout",None).failure(error);failure.facts.insert("milliseconds".into(),json!(duration.as_millis()));failure})}
    pub fn is_autocommit(&self)->bool{self.0.is_autocommit()}
    pub fn close(self)->std::result::Result<(),(Self,Failure)>{self.0.close().map_err(|(connection,error)|{let db=Self(connection,self.1);let failure=db.located(context("close",None).failure(error));(db,failure)})}
    pub fn execute_batch(&self,sql:&str)->Result<()>{self.0.execute_batch(sql).map_err(|error|self.located(context("execute_batch",Some(sql)).failure(error)))}
    pub fn execute(&self,sql:&str,params:impl Bindings)->Result<usize>{let ctx=bound("execute",sql,params).map_err(|e|self.located(e))?;self.0.execute(sql,rusqlite::params_from_iter(&ctx.bindings)).map_err(|error|self.located(ctx.failure(error)))}
    pub fn query_row<T>(&self,sql:&str,params:impl Bindings,f:impl FnOnce(&Row<'_>)->rusqlite::Result<T>)->Result<T>{let ctx=bound("query_row",sql,params).map_err(|e|self.located(e))?;self.0.query_row(sql,rusqlite::params_from_iter(&ctx.bindings),f).map_err(|error|self.located(ctx.failure(error)))}
    pub fn prepare(&self,sql:&str)->Result<Statement<'_>>{Ok(Statement{connection:self,native:self.0.prepare(sql).map_err(|error|self.located(context("prepare",Some(sql)).failure(error)))?,sql:sql.to_owned()})}
}
/// Transactions retain the owner's immediate SQLite context and report failed
/// rollback separately instead of allowing rusqlite's Drop to hide it.
pub struct Transaction<'a>{connection:&'a Connection,active:bool}
impl Connection {
    pub fn transaction(&mut self)->Result<Transaction<'_>>{self.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)}
    pub fn transaction_with_behavior(&mut self,behavior:rusqlite::TransactionBehavior)->Result<Transaction<'_>>{
        if self.1.is_none(){return Err(context("transaction_owner_missing",None).failure(rusqlite::Error::InvalidQuery));}
        let sql=match behavior {rusqlite::TransactionBehavior::Deferred=>"BEGIN DEFERRED",rusqlite::TransactionBehavior::Immediate=>"BEGIN IMMEDIATE",rusqlite::TransactionBehavior::Exclusive=>"BEGIN EXCLUSIVE",_=>"BEGIN IMMEDIATE"};
        self.execute_batch(sql)?;Ok(Transaction{connection:self,active:true})
    }
}
impl std::ops::Deref for Transaction<'_>{type Target=Connection;fn deref(&self)->&Connection{self.connection}}
impl Transaction<'_>{
    pub fn commit(mut self)->Result<()>{self.connection.execute_batch("COMMIT")?;self.active=false;Ok(())}
}
impl Drop for Transaction<'_>{fn drop(&mut self){
    if self.active&&!self.connection.is_autocommit(){
        if let Err(error)=self.connection.execute_batch("ROLLBACK"){
            let context=self.connection.1.as_ref().expect("transaction owner");
            let _=context.error("database_error","SQLite rollback failed",error.facts,None,true);
        }
    }
}}
pub struct Statement<'connection>{connection:&'connection Connection,native:rusqlite::Statement<'connection>,sql:String}
impl Statement<'_>{
    pub fn query_map<T,F>(&mut self,params:impl Bindings,f:F)->Result<Rows<'_,F>> where F:FnMut(&Row<'_>)->rusqlite::Result<T>{
        let ctx=Arc::new(bound("query_map",&self.sql,params).map_err(|e|self.connection.located(e))?);
        let rows=self.native.query_map(rusqlite::params_from_iter(&ctx.bindings),f).map_err(|error|self.connection.located(ctx.failure(error)))?;
        Ok(Rows{connection:self.connection,native:rows,context:ctx})
    }
}
pub struct Rows<'statement,F>{connection:&'statement Connection,native:rusqlite::MappedRows<'statement,F>,context:Arc<Context>}
impl<T,F> Iterator for Rows<'_,F> where F:FnMut(&Row<'_>)->rusqlite::Result<T>{type Item=Result<T>;fn next(&mut self)->Option<Self::Item>{self.native.next().map(|result|result.map_err(|error|self.connection.located(self.context.failure(error))))}}
pub trait OptionalExtension<T>{fn optional(self)->Result<Option<T>>;}
impl<T> OptionalExtension<T> for Result<T>{fn optional(self)->Result<Option<T>>{match self {Ok(value)=>Ok(Some(value)),Err(Failure{native:rusqlite::Error::QueryReturnedNoRows,..})=>Ok(None),Err(error)=>Err(error)}}}

#[cfg(test)] mod tests {
    use super::*;
    fn db()->Connection{Connection::open_with_flags(":memory:",OpenFlags::SQLITE_OPEN_READ_WRITE|OpenFlags::SQLITE_OPEN_CREATE).unwrap()}
    #[test]fn failed_statement_retains_exact_typed_bindings_and_native_error(){let db=db();db.execute_batch("CREATE TABLE t(i INTEGER UNIQUE,s TEXT,b BLOB)").unwrap();db.execute("INSERT INTO t VALUES(?1,?2,?3)",rusqlite::params![7,"text",vec![0u8,255]]).unwrap();let error=db.execute("INSERT INTO t VALUES(?1,?2,?3)",rusqlite::params![7,"rejected",Option::<String>::None]).unwrap_err();assert!(matches!(error.native,rusqlite::Error::SqliteFailure(..)));assert_eq!(error.facts["statement"],"INSERT INTO t VALUES(?1,?2,?3)");assert_eq!(error.facts["bindings"][0]["binding"],json!({"type":"integer","value":7}));assert_eq!(error.facts["bindings"][2]["binding"],json!({"type":"null"}));}
    #[test]fn row_conversion_failure_keeps_query_context_and_optional_absence_is_not_error(){let db=db();let mut stmt=db.prepare("SELECT ?1").unwrap();let error=stmt.query_map(["not-an-integer"],|row|row.get::<_,i64>(0)).unwrap().next().unwrap().unwrap_err();assert_eq!(error.facts["bindings"][0]["binding"]["value"],"not-an-integer");assert!(matches!(error.native,rusqlite::Error::InvalidColumnType(..)));assert_eq!(db.query_row("SELECT 1 WHERE 0",[],|r|r.get::<_,i64>(0)).optional().unwrap(),None);}
}

#[cfg(test)]mod owner_tests{
 use super::*;
 #[test]fn prepared_failures_keep_location_and_exclude_payload_bindings(){
  let db=Connection::open_in_memory().unwrap().with_owner(crate::Reporter::new("test-owner","1").context(None,None,None));
  let mut statement=db.prepare("SELECT ?1").unwrap();let error=statement.query_map(["private content"],|row|row.get::<_,i64>(0)).unwrap().next().unwrap().unwrap_err();
  assert!(error.facts.contains_key("database_path"));assert_eq!(error.facts["autocommit"],true);assert_eq!(error.facts["statement"],"SELECT ?1");assert!(!serde_json::to_string(&error.facts).unwrap().contains("private content"));
 }
 #[test]fn failed_commit_retains_native_code_and_rolls_back_owned_transaction(){
  let mut db=Connection::open_in_memory().unwrap().with_owner(crate::Reporter::new("test-owner","1").context(None,None,None));
  db.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE p(id INTEGER PRIMARY KEY);CREATE TABLE c(id INTEGER REFERENCES p(id) DEFERRABLE INITIALLY DEFERRED);").unwrap();
  let tx=db.transaction().unwrap();tx.execute("INSERT INTO c VALUES(?1)",[9]).unwrap();let error=tx.commit().unwrap_err();
  assert_eq!(error.facts["statement"],"COMMIT");assert_eq!(error.facts["sqlite_extended_code"],787);assert_eq!(error.facts["autocommit"],false);
  assert!(db.is_autocommit());assert_eq!(db.query_row("SELECT count(*) FROM c",[],|r|r.get::<_,i64>(0)).unwrap(),0);
 }
}

#[cfg(test)]mod close_tests{
 use super::*;
 #[test]fn native_busy_close_retains_connection_for_explicit_settlement(){
  let db=Connection::open_in_memory().unwrap();let mut statement=std::ptr::null_mut();
  unsafe{assert_eq!(rusqlite::ffi::sqlite3_prepare_v2(db.0.handle(),c"SELECT 1".as_ptr(),-1,&mut statement,std::ptr::null_mut()),rusqlite::ffi::SQLITE_OK);}
  let (db,error)=match db.close(){Err(e)=>e,Ok(())=>panic!("outstanding statement must prevent close")};
  assert_eq!(error.facts["phase"],"close");assert_eq!(error.facts["sqlite_extended_code"],rusqlite::ffi::SQLITE_BUSY);assert!(error.facts.contains_key("database_path"));
  unsafe{assert_eq!(rusqlite::ffi::sqlite3_finalize(statement),rusqlite::ffi::SQLITE_OK);}
  assert!(db.close().is_ok());
 }
}
