use crate::{Fault, Result};
use mrc_reporting::sqlite::{Connection,OptionalExtension};
use rusqlite::{ TransactionBehavior, params, types::Value as Sql};
use serde::Deserialize;
use serde_json::{Value,json};
use std::path::Path;
use std::os::unix::fs::OpenOptionsExt;

// Store definitions belong to the component, not exchangeable SQL files.
const SCHEMA: &str = r#"CREATE TABLE scratch_text (
    key INTEGER PRIMARY KEY,
    value TEXT NOT NULL UNIQUE
);
CREATE TABLE scratch_versions (
    seq INTEGER NOT NULL,
    pad TEXT NOT NULL,
    id INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    origin_run TEXT NOT NULL,
    turn INTEGER NOT NULL,
    call_id TEXT NOT NULL,
    retired INTEGER NOT NULL,
    title_key INTEGER NOT NULL REFERENCES scratch_text(key),
    summary_key INTEGER NOT NULL REFERENCES scratch_text(key),
    body_key INTEGER NOT NULL REFERENCES scratch_text(key),
    PRIMARY KEY (pad, seq),
    UNIQUE (pad, id, revision),
    UNIQUE (pad, origin_run, call_id)
);
CREATE VIEW scratch_revision AS
 SELECT r.seq,r.pad,r.id,r.revision,r.origin_run,r.turn,r.call_id,r.retired,
        title.value AS title,summary.value AS summary,body.value AS body,
        first.turn AS created_turn,first.origin_run AS created_run
 FROM scratch_versions r
 JOIN scratch_versions first ON first.pad=r.pad AND first.id=r.id AND first.revision=1
 JOIN scratch_text title ON title.key=r.title_key
 JOIN scratch_text summary ON summary.key=r.summary_key
 JOIN scratch_text body ON body.key=r.body_key;
CREATE VIEW scratch_current AS
 SELECT r.* FROM scratch_revision r WHERE NOT EXISTS (
   SELECT 1 FROM scratch_versions later WHERE later.pad=r.pad AND later.id=r.id AND later.revision>r.revision
 );
PRAGMA application_id=1297236819;
PRAGMA user_version=1;
"#;

const PROGRESS_MIGRATION: &str = r#"-- Applied atomically with the first published progress revision in this store.
ALTER TABLE scratch_versions ADD COLUMN progress_fields INTEGER NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX scratch_progress_identity ON scratch_versions(pad)
    WHERE progress_fields != 0 AND revision = 1;
DROP VIEW scratch_current;
DROP VIEW scratch_revision;
CREATE VIEW scratch_revision AS
 SELECT r.seq,r.pad,r.id,r.revision,r.origin_run,r.turn,r.call_id,r.retired,
        title.value AS title,summary.value AS summary,body.value AS body,
        first.turn AS created_turn,first.origin_run AS created_run,r.progress_fields
 FROM scratch_versions r
 JOIN scratch_versions first ON first.pad=r.pad AND first.id=r.id AND first.revision=1
 JOIN scratch_text title ON title.key=r.title_key
 JOIN scratch_text summary ON summary.key=r.summary_key
 JOIN scratch_text body ON body.key=r.body_key;
CREATE VIEW scratch_current AS
 SELECT r.* FROM scratch_revision r WHERE NOT EXISTS (
   SELECT 1 FROM scratch_versions later WHERE later.pad=r.pad AND later.id=r.id AND later.revision>r.revision
 );
PRAGMA user_version=2;
"#;

#[cfg(test)]
mod schema_tests {
    use super::{PROGRESS_MIGRATION, SCHEMA};

    #[test]
    fn internal_schema_and_progress_migration_preserve_notes() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        assert_eq!(db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), 1);
        db.execute_batch("INSERT INTO scratch_text VALUES (1,'title'),(2,'summary'),(3,'body');
            INSERT INTO scratch_versions VALUES (1,'run',1,1,'origin',1,'call',0,1,2,3);").unwrap();
        db.execute_batch(PROGRESS_MIGRATION).unwrap();
        assert_eq!(db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap(), 2);
        let note: (String, String, String, i64) = db.query_row(
            "SELECT title,summary,body,progress_fields FROM scratch_current",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ).unwrap();
        assert_eq!(note, ("title".into(), "summary".into(), "body".into(), 0));
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Args {
    pub id:Option<i64>, pub revision:Option<i64>, pub expected_revision:Option<i64>,
    pub turn:Option<i64>, pub pad_revision:Option<i64>, pub before_revision:Option<i64>,
    pub before:Option<i64>, pub retired:Option<bool>, pub query:Option<String>,
    pub progress:Option<String>, pub prospect:Option<String>,
    pub title:Option<String>, pub summary:Option<String>, pub body:Option<String>,
}

fn bindings(values:&[Sql])->Vec<&dyn rusqlite::ToSql> {
    values.iter().map(|value|value as &dyn rusqlite::ToSql).collect()
}
pub struct Store { db:Connection, pad:String, goal:bool }
fn entry(row:&rusqlite::Row<'_>)->rusqlite::Result<Value>{
    let mut result=json!({"id":row.get::<_,i64>("id")?,"revision":row.get::<_,i64>("revision")?,
        "pad_revision":row.get::<_,i64>("seq")?,"turn":row.get::<_,i64>("turn")?,"run":row.get::<_,String>("origin_run")?,
        "retired":row.get::<_,bool>("retired")?,"title":row.get::<_,String>("title")?,
        "created_turn":row.get::<_,i64>("created_turn")?,"created_run":row.get::<_,String>("created_run")?});
    let is_progress = match row.as_ref().column_index("progress_fields") {
        Ok(index) => row.get::<_,i64>(index)? != 0,
        Err(rusqlite::Error::InvalidColumnName(_)) => false, // Original Scratch schema.
        Err(err) => return Err(err),
    };
    let body = row.get::<_,String>("body")?;
    let summary = row.get::<_,String>("summary")?;
    if is_progress {
        result["kind"]=json!("progress");
        result["progress"]=Value::String(body);
        result["prospect"]=Value::String(summary);
    } else {
        result["body"]=Value::String(body);
        result["summary"]=Value::String(summary);
    }
    Ok(result)
}
fn text<'a>(name: &str, s: Option<&'a str>, limit: usize, required: bool) -> Result<&'a str> {
    let s = s.unwrap_or("");
    if required && s.trim().is_empty() {
        return Err(Fault::input(&format!("{name} must be nonblank.")));
    }
    if s.len() > limit || s.contains('\0') {
        return Err(Fault::input(&format!("{name} accepts up to {limit} UTF-8 bytes and no NUL.")));
    }
    Ok(s)
}
impl Store {
    pub fn open(path:&Path,pad:&str,goal:bool,ctx:&mrc_reporting::Context)->Result<Self>{
        if !path.is_absolute() || pad.is_empty() {return Err(Fault::binding());}
        let empty = || -> Result<Connection> {
            let db = Connection::open_in_memory()?.with_owner(ctx.clone());
            db.execute_batch(SCHEMA)?;
            Ok(db)
        };
        let db = if path.try_exists().map_err(|e| Fault::io(e,path))? {
            let mut db = Connection::open_with_flags(path,rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?.with_owner(ctx.clone());
            db.busy_timeout(std::time::Duration::from_secs(5))?;
            let tx = db.transaction()?;
            let initialized = Self::initialized(&tx)?;
            tx.commit()?;
            // A concurrent first write may have created the file but not yet committed.
            if initialized { db } else { empty()? }
        } else { empty()? };
        Ok(Self{db,pad:pad.into(),goal})
    }

    fn initialized(db:&Connection)->Result<bool> {
        let identity:i64=db.query_row("PRAGMA application_id",[],|row|row.get(0))?;
        let version:i64=db.query_row("PRAGMA user_version",[],|row|row.get(0))?;
        if identity==1297236819 && matches!(version,1|2) { return Ok(true); }
        if identity==0 && version==0 && !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)",[],|row|row.get::<_,bool>(0))? {
            return Ok(false);
        }
        Err(Fault{code:"database_error",message:"Unrecognized Scratch database or schema version.".into(),facts:json!({"application_id":identity,"user_version":version}).as_object().unwrap().clone(),recoverable:false,terminal:None})
    }

    pub fn for_write(path:&Path,pad:&str,goal:bool,ctx:&mrc_reporting::Context)->Result<Self>{
        if !path.is_absolute() || pad.is_empty(){return Err(Fault::binding());}
        std::fs::OpenOptions::new().create(true).write(true).truncate(false).mode(0o600).open(path)
            .map_err(|e| Fault::io(e,path))?;
        let mut db=Connection::open_with_flags(path,rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?.with_owner(ctx.clone());
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !Self::initialized(&tx)? {tx.execute_batch(SCHEMA)?;}
        tx.commit()?;
        Ok(Self{db,pad:pad.into(),goal})
    }
    pub fn read(&self,a:&Args)->Result<Value>{
        if (a.revision.is_some() && a.id.is_none()) || [a.revision,a.turn,a.pad_revision].iter().flatten().count()>1 {
            return Err(Fault::input("Choose a single historical selector. Entry revision requires an ID."));
        }
        if self.goal && (a.id.is_none() || a.turn.is_some() || a.pad_revision.is_some()){return Err(Fault::input("Choose a Goal entry ID and optionally its revision."));}
        if let Some(id)=a.id {
            let sql="SELECT * FROM scratch_revision WHERE pad=?1 AND id=?2 AND (?3 IS NULL OR revision=?3)
                AND (?4 IS NULL OR seq<=?4) AND (?5 IS NULL OR turn<=?5) ORDER BY revision DESC LIMIT 1";
            return self.db.query_row(sql,params![self.pad,id,a.revision,a.pad_revision,a.turn],|row| {
                let mut selected=entry(row)?;
                selected["call_id"]=json!(row.get::<_,String>("call_id")?);
                Ok(selected)
            }).optional()?
                .ok_or_else(||Fault::input("No such entry at this revision."));
        }
        let sql="WITH chosen AS (SELECT id,max(seq) AS seq FROM scratch_revision WHERE pad=?1
            AND (?2 IS NULL OR seq<=?2) AND (?3 IS NULL OR turn<=?3) GROUP BY id)
            SELECT * FROM scratch_revision WHERE pad=?1 AND seq IN (SELECT seq FROM chosen) AND NOT retired ORDER BY id";
        let mut stmt=self.db.prepare(sql)?;
        let rows=stmt.query_map(params![self.pad,a.pad_revision,a.turn],entry)?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
        Ok(json!({"entries":rows}))
    }
    pub fn history(&self,a:&Args)->Result<Value>{
        let id=a.id.ok_or_else(||Fault::input("Missing entry ID."))?;
        let mut s=self.db.prepare("SELECT revision,seq,origin_run,turn,retired,call_id FROM scratch_revision
            WHERE pad=?1 AND id=?2 AND (?3 IS NULL OR revision<?3) ORDER BY revision DESC LIMIT 33")?;
        let mut rows=s.query_map(params![self.pad,id,a.before_revision],|r|Ok(json!({
            "revision":r.get::<_,i64>(0)?,"pad_revision":r.get::<_,i64>(1)?,"run":r.get::<_,String>(2)?,
            "turn":r.get::<_,i64>(3)?,"retired":r.get::<_,bool>(4)?,"call_id":r.get::<_,String>(5)?})))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
        let next=if rows.len()>32 {rows.pop();rows.last().map(|r|r["revision"].clone())}else{None};
        Ok(json!({"id":id,"revisions":rows,"next_cursor":next}))
    }
    pub fn list(&mut self,a:&Args,index:bool)->Result<Value>{
        let tx=self.db.transaction()?;
        let mut predicate=String::from("pad=? AND retired=?");
        let mut args=vec![Sql::Text(self.pad.clone()),Sql::Integer(if a.retired.unwrap_or(false) {1} else {0})];
        let query=a.query.as_deref().unwrap_or("");
        let terms:Vec<_>=query.split_whitespace().collect();
        if query.len()>256 || terms.len()>16 {return Err(Fault::input("Use up to 16 search terms within 256 bytes."));}
        for term in &terms {
            predicate.push_str(" AND instr(lower(title||char(10)||summary||char(10)||body),lower(?))>0");
            args.push(Sql::Text((*term).into()));
        }
        let count:i64=tx.query_row(&format!("SELECT count(*) FROM scratch_current WHERE {predicate}"),
            bindings(&args).as_slice(),|r|r.get(0))?;
        if let Some(before)=a.before {predicate.push_str(" AND seq<?");args.push(Sql::Integer(before));}
        let mut entries=Vec::new();
        let mut more=false;
        {
            let mut s=tx.prepare(&format!("SELECT * FROM scratch_current WHERE {predicate} ORDER BY seq DESC LIMIT 17"))?;
            let rows=s.query_map(bindings(&args).as_slice(),entry)?;
            for row in rows {
                if entries.len()==16 {more=true;break;}
                let mut e=row?;
                let body=e.as_object_mut().unwrap().remove("body").unwrap();
                if let Some(term)=terms.first() {
                    let body=body.as_str().unwrap();
                    let at=body.to_ascii_lowercase().find(&term.to_ascii_lowercase()).unwrap_or(0);
                    e["excerpt"]=json!(body[at..].chars().take(180).collect::<String>());
                }
                if index {
                    e=json!({"id":e["id"],"revision":e["revision"],"title":e["title"],"summary":e["summary"],"pad_revision":e["pad_revision"]});
                }
                entries.push(e);
            }
        }
        let before=if more {entries.last().map(|e|e["pad_revision"].clone())}else{None};
        tx.commit()?;
        Ok(json!({"entries":entries,"total":count,"next_cursor":before}))
    }
    fn update_progress(&mut self, a: &Args, run: &str, turn: i64, call: &str) -> Result<Value> {
        // The receipt distinguishes a field omitted by the caller from an explicit clear.
        let fields = (a.progress.is_some() as i64) | ((a.prospect.is_some() as i64) << 1);
        if fields == 0 {
            return Err(Fault::input("Supply progress, prospect, or both."));
        }
        text("progress", a.progress.as_deref(), 16384, false)?;
        text("prospect", a.prospect.as_deref(), 16384, false)?;

        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? == 1 {
            tx.execute_batch(PROGRESS_MIGRATION)?;
        }
        let prior = tx.query_row(
            "SELECT * FROM scratch_revision WHERE pad=? AND origin_run=? AND call_id=?",
            params![self.pad, run, call],
            |row| Ok((row.get::<_, i64>("progress_fields")?, entry(row)?)),
        ).optional()?;
        if let Some((original_fields, previous)) = prior {
            if original_fields != fields || previous["turn"] != turn
                || a.progress.as_ref().is_some_and(|s| previous["progress"].as_str() != Some(s.as_str()))
                || a.prospect.as_ref().is_some_and(|s| previous["prospect"].as_str() != Some(s.as_str()))
            {
                return Err(Fault::input("Call ID already belongs to a different Scratch edit."));
            }
            return Ok(json!({"id":previous["id"], "revision":previous["revision"], "pad_revision":previous["pad_revision"]}));
        }

        let current = tx.query_row(
            "SELECT * FROM scratch_current WHERE pad=? AND progress_fields!=0",
            [&self.pad], entry,
        ).optional()?.unwrap_or(Value::Null);
        let (seq, next_id): (i64, i64) = tx.query_row(
            "SELECT coalesce(max(seq),0)+1,coalesce(max(id),0)+1 FROM scratch_versions WHERE pad=?",
            [&self.pad], |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let id = current["id"].as_i64().unwrap_or(next_id);
        let revision = current["revision"].as_i64().unwrap_or(0) + 1;
        let progress = a.progress.as_deref().or(current["progress"].as_str()).unwrap_or("");
        let prospect = a.prospect.as_deref().or(current["prospect"].as_str()).unwrap_or("");
        let retired = progress.is_empty() && prospect.is_empty();
        if current.is_null() && retired {
            return Err(Fault::input("There is no progress entry to clear."));
        }

        let title = intern(&tx, "Run progress")?;
        let body = intern(&tx, progress)?;
        let summary = intern(&tx, prospect)?;
        tx.execute(
            "INSERT INTO scratch_versions(pad,seq,id,revision,origin_run,turn,call_id,retired,title_key,body_key,summary_key,progress_fields)
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            params![self.pad, seq, id, revision, run, turn, call, retired, title, body, summary, fields],
        )?;
        check_run_capacity(&tx, &self.pad)?;
        tx.commit()?;
        Ok(json!({"id":id, "revision":revision, "pad_revision":seq}))
    }
    pub fn change(&mut self,operation:&str,a:&Args,run:&str,turn:i64,call:&str)->Result<Value>{
        if operation=="update" {
            return self.update_progress(a,run,turn,call);
        }
        let create=operation=="write"; let retired=operation=="retire";
        if !retired && !create && a.title.is_none() && a.summary.is_none() && a.body.is_none() {
            return Err(Fault::input("Supply at least one field to revise."));
        }
        let title=text("title",a.title.as_deref(),160,create || a.title.is_some())?;
        let summary=text("summary",a.summary.as_deref(),480,self.goal && (create || a.summary.is_some()))?;
        let body=text("body",a.body.as_deref(),16384,!self.goal && (create || a.body.is_some()))?;
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // A Run owns its call IDs. Re-observing a delivered mutation returns its original receipt.
        let existing=tx.query_row("SELECT * FROM scratch_revision WHERE pad=? AND origin_run=? AND call_id=?",
            params![self.pad,run,call],entry).optional()?;
        if let Some(prior)=existing {
            let rev=prior["revision"].as_i64().expect("SQLite revision");
            if prior["kind"]=="progress" || create!=(rev==1) || retired!=prior["retired"].as_bool().expect("SQLite flag") || prior["turn"]!=turn
                || (!create && (prior["id"].as_i64()!=a.id || a.expected_revision!=Some(rev-1)))
                || (a.title.is_some() && prior["title"]!=title)
                || (a.summary.is_some() && prior["summary"]!=summary)
                || (a.body.is_some() && prior["body"]!=body) {
                return Err(Fault::input("Call ID already belongs to a different Scratch edit."));
            }
            return Ok(json!({"id":prior["id"],"revision":rev,"pad_revision":prior["pad_revision"]}));
        }
        let (seq,next_id):(i64,i64)=tx.query_row("SELECT coalesce(max(seq),0)+1,coalesce(max(id),0)+1 FROM scratch_versions WHERE pad=?",[&self.pad],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let (id,rev,title,summary,body)=if create {(next_id,1,title.to_owned(),summary.to_owned(),body.to_owned())}else{
            let id=a.id.ok_or_else(||Fault::input("Missing entry ID."))?;
            let prev=tx.query_row("SELECT * FROM scratch_current WHERE pad=? AND id=? AND NOT retired",params![self.pad,id],
                entry).optional()?.ok_or_else(||Fault::input("No active entry with that ID."))?;
            if prev["kind"]=="progress" {return Err(Fault::input("Use run_progress_update to change or clear this entry."));}
            let previous_revision=prev["revision"].as_i64().expect("SQLite revision");
            if a.expected_revision!=Some(previous_revision){return Err(Fault::input("Entry changed. Read the current revision before revising."));}
            (id,previous_revision+1,a.title.as_deref().unwrap_or(prev["title"].as_str().unwrap()).to_owned(),
                a.summary.as_deref().unwrap_or(prev["summary"].as_str().unwrap()).to_owned(),
                if retired {String::new()} else {a.body.as_deref().unwrap_or(prev["body"].as_str().unwrap()).to_owned()})
        };
        let (title_key,summary_key,body_key)=(intern(&tx,&title)?,intern(&tx,&summary)?,intern(&tx,&body)?);
        tx.execute("INSERT INTO scratch_versions(pad,seq,id,revision,origin_run,turn,call_id,retired,title_key,summary_key,body_key) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            params![self.pad,seq,id,rev,run,turn,call,retired,title_key,summary_key,body_key])?;
        if !self.goal {check_run_capacity(&tx,&self.pad)?;}
        tx.commit()?;
        Ok(json!({"id":id,"revision":rev,"pad_revision":seq}))
    }
}

fn intern(db:&Connection,value:&str)->mrc_reporting::sqlite::Result<i64>{
    db.execute("INSERT INTO scratch_text(value) VALUES(?) ON CONFLICT(value) DO NOTHING",[value])?;
    db.query_row("SELECT key FROM scratch_text WHERE value=?",[value],|row|row.get(0))
}

fn check_run_capacity(db:&Connection,pad:&str)->Result<()> {
    let (count,size):(i64,i64)=db.query_row("SELECT count(*),coalesce(sum(length(CAST(body||summary||title AS BLOB))),0)
        FROM scratch_current WHERE pad=? AND NOT retired",[pad],|r|Ok((r.get(0)?,r.get(1)?)))?;
    if count>64 || size>65536{return Err(Fault::input("Run pad is full. Shorten or retire an entry before adding more."));}
    Ok(())
}

#[test]
fn multibyte_title_rejection_matches_the_published_byte_bound() {
    let title = "å".repeat(80);
    assert!(text("title", Some(&title), 160, true).is_ok());
    let long = "å".repeat(81);
    let error = text("title", Some(&long), 160, true).err().unwrap();
    assert!(error.message.contains("title") && error.message.contains("160 UTF-8 bytes"));
    let defs = crate::schema::definitions("mrc-run-scratch");
    let write = defs.iter().find(|d| d["name"]=="run_scratch_write").unwrap();
    assert_eq!(write["parameters"]["properties"]["title"]["x-max-utf8-bytes"], 160);
}
