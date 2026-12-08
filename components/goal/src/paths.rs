//! Goal-owned path index. Paths are interpreted on the executor, never probed here.
use crate::{error::{Error,Result},goals::resolve_goal};
use mrc_discovery_protocol::interfaces::goal::{GoalPath,Operation,PathDefinition,MAX_PATHS};
use mrc_reporting::sqlite::{Connection,OptionalExtension};use rusqlite::{Row,params};
use serde_json::{Value,json};

pub const SCHEMA:&str=r#"
CREATE TABLE goal_paths(
 id TEXT PRIMARY KEY NOT NULL,
 goal_id TEXT NOT NULL REFERENCES goals(id),
 path TEXT NOT NULL,
 description TEXT,
 working_directory INTEGER NOT NULL CHECK(working_directory IN (0,1)),
 UNIQUE(goal_id,path)
);
CREATE UNIQUE INDEX goal_working_directory ON goal_paths(goal_id) WHERE working_directory=1;
"#;
fn entry(row:&Row<'_>)->rusqlite::Result<GoalPath>{
 Ok(GoalPath{id:row.get(0)?,definition:PathDefinition{path:row.get(1)?,description:row.get(2)?,working_directory:row.get(3)?}})
}
fn get(db:&Connection,goal_id:&str,id:&str)->Result<GoalPath>{
 db.query_row("SELECT id,path,description,working_directory FROM goal_paths WHERE goal_id=?1 AND id=?2",params![goal_id,id],entry)
  .optional()?.ok_or_else(||Error::new("not_found","goal path not found"))
}
fn select_working_directory(db:&Connection,goal_id:&str,working_directory:bool)->Result<()>{
 if working_directory{db.execute("UPDATE goal_paths SET working_directory=0 WHERE goal_id=?1 AND working_directory=1",[goal_id])?;}
 Ok(())
}
fn changed(db:&Connection,goal_id:&str)->Result<()>{
 db.execute("UPDATE goals SET revision=revision+1 WHERE id=?1",[goal_id])?;
 Ok(())
}
pub fn execute(db:&Connection,operation:Operation)->Result<Value>{
 match operation{
  Operation::GoalPathList{goal}=>{
   let id=resolve_goal(db,&goal)?;
   let entries=db.prepare("SELECT id,path,description,working_directory FROM goal_paths WHERE goal_id=?1 ORDER BY id")?
    .query_map([&id],entry)?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
   Ok(json!({"goal_id":id,"entries":entries}))
  },
  Operation::GoalPathGet{goal,path_id}=>{
   let id=resolve_goal(db,&goal)?;
   Ok(json!({"goal_id":id,"entry":get(db,&id,&path_id)?}))
  },
  Operation::GoalPathAdd{goal,definition:d}=>{
   let id=resolve_goal(db,&goal)?;
   let count:i64=db.query_row("SELECT count(*) FROM goal_paths WHERE goal_id=?1",[&id],|r|r.get(0))?;
   if count>=MAX_PATHS as i64{return Err(Error::invalid("goal path index is full"));}
   let path_id=uuid::Uuid::new_v4().to_string();
   select_working_directory(db,&id,d.working_directory)?;
   db.execute("INSERT INTO goal_paths(id,goal_id,path,description,working_directory) VALUES(?1,?2,?3,?4,?5)",params![path_id,id,d.path,d.description,d.working_directory])?;
   changed(db,&id)?;
   Ok(json!({"goal_id":id,"entry":get(db,&id,&path_id)?}))
  },
  Operation::GoalPathUpdate{goal,path_id,definition:d}=>{
   let id=resolve_goal(db,&goal)?;
   get(db,&id,&path_id)?;
   select_working_directory(db,&id,d.working_directory)?;
   db.execute("UPDATE goal_paths SET path=?3,description=?4,working_directory=?5 WHERE goal_id=?1 AND id=?2",params![id,path_id,d.path,d.description,d.working_directory])?;
   changed(db,&id)?;
   Ok(json!({"goal_id":id,"entry":get(db,&id,&path_id)?}))
  },
  Operation::GoalPathRemove{goal,path_id}=>{
   let id=resolve_goal(db,&goal)?;
   if db.execute("DELETE FROM goal_paths WHERE goal_id=?1 AND id=?2",params![id,path_id])?==0{
    return Err(Error::new("not_found","goal path not found"));
   }
   changed(db,&id)?;
   Ok(json!({"deleted":1}))
  },
  _=>unreachable!("path operation"),
 }
}
