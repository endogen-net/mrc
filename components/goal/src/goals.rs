//! Goal definition storage. No interaction history or activity lifecycle.
use crate::{contract::Operation,error::{Error,Result}};
use mrc_wire_session::goal::*;
use mrc_reporting::sqlite::{Connection,OptionalExtension};use rusqlite::{params};
use serde_json::{Value,json};
pub const SCHEMA:&str=r#"
CREATE TABLE goals(id TEXT PRIMARY KEY NOT NULL,name TEXT UNIQUE NOT NULL,instructions TEXT NOT NULL,scope_id TEXT NOT NULL,runtime_ref TEXT NOT NULL,revision INTEGER NOT NULL DEFAULT 0,model TEXT,reasoning_effort TEXT,account TEXT,tool_profiles TEXT,active INTEGER NOT NULL DEFAULT 1 CHECK(active IN (0,1)),inline_tool_profiles TEXT NOT NULL DEFAULT '[]',policies TEXT NOT NULL DEFAULT '[]');
CREATE TABLE goal_locations(goal_id TEXT NOT NULL REFERENCES goals(id),host TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(goal_id,host,path));
CREATE INDEX location_goals ON goal_locations(host,path,goal_id);
CREATE TABLE default_goal(singleton INTEGER PRIMARY KEY CHECK(singleton=1),goal_id TEXT NOT NULL REFERENCES goals(id));
CREATE TABLE goal_resources(goal_id TEXT PRIMARY KEY NOT NULL REFERENCES goals(id),resources_json TEXT NOT NULL);
"#;
/// Internal names are not filesystem paths: accept only their canonical spelling.
fn validate_name(name:&str)->Result<()> {
 if !name.starts_with('/') || name.len()>256 || name.chars().any(|c|c.is_control() || c=='\\')
  || name[1..].split('/').any(|part|part.is_empty() || part=="." || part==".." || part.trim()!=part) {
  return Err(Error::invalid("Goal name must be an absolute internal path (up to 256 UTF-8 bytes), with nonempty segments, no . or .., controls, backslashes, or surrounding segment whitespace"));
 }
 Ok(())
}
pub fn resolve_goal(db:&Connection,selector:&Selector)->Result<String>{
 let (column,value)=match selector{Selector::Id{id}=>("id",id),Selector::Name{name}=>("name",name)};
 db.query_row(&format!("SELECT id FROM goals WHERE {column}=?1"),[value],|r|r.get(0)).optional()?.ok_or_else(||Error::new("not_found","goal not found"))
}
const COMMAND_TABLE:&str="CREATE TABLE IF NOT EXISTS goal_commands(goal_id TEXT PRIMARY KEY REFERENCES goals(id) ON DELETE CASCADE, commands_json TEXT NOT NULL)";
fn read_commands(db:&Connection,id:&str)->Result<Vec<ShellCommand>>{
 let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='goal_commands')",[],|row|row.get(0))?;
 if !exists{return Ok(Vec::new());}
 let raw:Option<String>=db.query_row("SELECT commands_json FROM goal_commands WHERE goal_id=?1",[id],|row|row.get(0)).optional()?;
 raw.map(|text|serde_json::from_str(&text).map_err(|_|Error::new("database_error","invalid stored Goal commands"))).transpose().map(Option::unwrap_or_default)
}
fn save_commands(db:&Connection,id:&str,commands:&[ShellCommand])->Result<()> {
 db.execute_batch(COMMAND_TABLE)?;
 db.execute("INSERT INTO goal_commands VALUES(?1,?2) ON CONFLICT(goal_id) DO UPDATE SET commands_json=excluded.commands_json",params![id,serde_json::to_string(commands).expect("Goal commands")])?;
 Ok(())
}
// Storage encloses revision admission, command edits and the returned Goal in one transaction.
fn reserve_command_revision(db:&Connection,selector:&Selector,revision:i64)->Result<String>{
 let id=resolve_goal(db,selector)?;
 if db.execute("UPDATE goals SET revision=revision+1 WHERE id=?1 AND revision=?2",params![id,revision])?!=1 {
  return Err(Error::new("conflict","goal revision changed"));
 }
 Ok(id)
}
fn store_command_result(db:&Connection,id:&str,commands:&[ShellCommand])->Result<Value>{
 save_commands(db,id,commands)?;
 Ok(json!({"goal":goal(db,id)?}))
}
fn goal(db:&Connection,id:&str)->Result<Goal>{
 let mut g=db.query_row("SELECT id,name,instructions,scope_id,runtime_ref,revision,model,reasoning_effort,account,active,inline_tool_profiles,policies FROM goals WHERE id=?1",[id],|r|Ok(Goal{commands:vec![],active:r.get(9)?,id:r.get(0)?,revision:r.get(5)?,resources:Resources::default(),definition:GoalDefinition{name:r.get(1)?,instructions:r.get(2)?,scope_id:r.get(3)?,runtime_ref:r.get(4)?,model:r.get(6)?,account:r.get(8)?,inline_tool_profiles:serde_json::from_str(&r.get::<_,String>(10)?).map_err(|e|rusqlite::Error::FromSqlConversionFailure(10,rusqlite::types::Type::Text,Box::new(e)))?,policies:serde_json::from_str(&r.get::<_,String>(11)?).map_err(|e|rusqlite::Error::FromSqlConversionFailure(11,rusqlite::types::Type::Text,Box::new(e)))?,reasoning_effort:r.get::<_,Option<String>>(7)?.map(|v|serde_json::from_str(&v).map_err(|e|rusqlite::Error::FromSqlConversionFailure(7,rusqlite::types::Type::Text,Box::new(e)))).transpose()?,locations:vec![]}}))?;
 g.commands=read_commands(db,id)?;
 g.resources=db.query_row("SELECT resources_json FROM goal_resources WHERE goal_id=?1",[id],|r|{
  let raw:String=r.get(0)?;
  serde_json::from_str(&raw).map_err(|e|rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,Box::new(e)))
 }).optional()?.unwrap_or_default();
 g.definition.locations=db.prepare("SELECT host,path FROM goal_locations WHERE goal_id=?1 ORDER BY host,path")?.query_map([id],|r|Ok(Location{host:r.get(0)?,path:r.get(1)?}))?.collect::<mrc_reporting::sqlite::Result<_>>()?;Ok(g)
}
fn locations(db:&Connection,id:&str,locations:Vec<Location>)->Result<()>{db.execute("DELETE FROM goal_locations WHERE goal_id=?1",[id])?;for l in locations{db.execute("INSERT INTO goal_locations VALUES(?1,?2,?3)",params![id,l.host,l.path])?;}Ok(())}
fn list_goal_ids(db:&Connection,after:Option<String>,limit:usize,status:StatusFilter)->Result<Vec<String>>{Ok(db.prepare("SELECT id FROM goals WHERE (?1 IS NULL OR id>?1) AND (?3 IS NULL OR active=?3) ORDER BY id LIMIT ?2")?.query_map(params![after,limit as i64+1,status.active()],|r|r.get(0))?.collect::<mrc_reporting::sqlite::Result<_>>()?)}
fn page(mut entries:Vec<Value>,limit:usize,id:&str)->Value{let more=entries.len()>limit;entries.truncate(limit);let next=if more{entries.last().map(|v|v[id].clone())}else{None};json!({"entries":entries,"next_after_id":next})}
fn effort(value:&Option<mrc_wire_provider::turn::Effort>)->Option<String>{value.as_ref().map(|value|serde_json::to_string(value).expect("effort serialization"))}
fn delete_goal(db:&Connection,id:&str)->Result<()>{
 db.execute("DELETE FROM default_goal WHERE goal_id=?1",[id])?;
 db.execute("DELETE FROM goal_locations WHERE goal_id=?1",[id])?;
 db.execute("DELETE FROM goal_paths WHERE goal_id=?1",[id])?;
 db.execute("DELETE FROM goal_resources WHERE goal_id=?1",[id])?;
 db.execute("DELETE FROM goals WHERE id=?1",[id])?;
 Ok(())
}
pub fn execute(db:&Connection,operation:Operation)->Result<Value>{
 match operation {
  op @ (Operation::GoalPathList{..}|Operation::GoalPathGet{..}|Operation::GoalPathAdd{..}|Operation::GoalPathUpdate{..}|Operation::GoalPathRemove{..})=>crate::paths::execute(db,op),
  Operation::DefaultGet{}=>{let id:Option<String>=db.query_row("SELECT goal_id FROM default_goal WHERE singleton=1",[],|r|r.get(0)).optional()?;Ok(json!({"goal":id.map(|id|goal(db,&id)).transpose()?}))},
  Operation::DefaultSet{goal:g}=>{let id=g.as_ref().map(|g|resolve_goal(db,g)).transpose()?;db.execute("DELETE FROM default_goal",[])?;if let Some(id)=id{db.execute("INSERT INTO default_goal VALUES(1,?1)",[id])?;}execute(db,Operation::DefaultGet{})},
  Operation::GoalListDirectory{path,after_id,limit,status}=>execute(db,Operation::GoalList{status,location:Some(Location{host:crate::configuration::hostname()?,path}),after_id,limit}),
  Operation::GoalCreate{definition:d}=>{validate_name(&d.name)?;let id=uuid::Uuid::new_v4().to_string();db.execute("INSERT INTO goals(id,name,instructions,scope_id,runtime_ref,model,reasoning_effort,account,inline_tool_profiles,policies) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![id,d.name,d.instructions,d.scope_id,d.runtime_ref,d.model,effort(&d.reasoning_effort),d.account,serde_json::to_string(&d.inline_tool_profiles).expect("inline profiles"),serde_json::to_string(&d.policies).expect("policies")])?;locations(db,&id,d.locations)?;Ok(json!({"goal":goal(db,&id)?}))}
  Operation::GoalUpdate{goal:g,definition:d,expected_revision}=>{validate_name(&d.name)?;let id=resolve_goal(db,&g)?;if let Some(revision)=expected_revision {if goal(db,&id)?.revision!=revision{return Err(Error::new("conflict","goal revision changed"));}}db.execute("UPDATE goals SET name=?2,instructions=?3,scope_id=?4,runtime_ref=?5,model=?6,reasoning_effort=?7,account=?8,inline_tool_profiles=?9,policies=?10,revision=revision+1 WHERE id=?1",params![id,d.name,d.instructions,d.scope_id,d.runtime_ref,d.model,effort(&d.reasoning_effort),d.account,serde_json::to_string(&d.inline_tool_profiles).expect("inline profiles"),serde_json::to_string(&d.policies).expect("policies")])?;locations(db,&id,d.locations)?;Ok(json!({"goal":goal(db,&id)?}))}
  Operation::GoalDelete{goal:g}=>{let id=resolve_goal(db,&g)?;delete_goal(db,&id)?;Ok(json!({"deleted":1}))},
  Operation::GoalDeleteDirectory{path}=>{
   let host=crate::configuration::hostname()?;
   let ids=db.prepare("SELECT goal_id FROM goal_locations WHERE host=?1 AND path=?2 ORDER BY goal_id")?.query_map(params![host,path],|r|r.get::<_,String>(0))?.collect::<mrc_reporting::sqlite::Result<Vec<_>>>()?;
   for id in &ids{delete_goal(db,id)?;}
   Ok(json!({"deleted":ids.len()}))
  },
  Operation::GoalCommandsSet{goal,expected_revision,commands}=>{
   let id=reserve_command_revision(db,&goal,expected_revision)?;
   store_command_result(db,&id,&commands)
  },
  Operation::GoalCommandSet{goal,expected_revision,command}=>{
   let id=reserve_command_revision(db,&goal,expected_revision)?;
   let mut commands=read_commands(db,&id)?;
   match commands.iter_mut().find(|saved|saved.name==command.name) {
    Some(saved)=>*saved=command,
    None=>commands.push(command),
   }
   validate_commands(&commands)?;
   store_command_result(db,&id,&commands)
  },
  Operation::GoalCommandRemove{goal,expected_revision,name}=>{
   let id=reserve_command_revision(db,&goal,expected_revision)?;
   let mut commands=read_commands(db,&id)?;
   let index=commands.iter().position(|saved|saved.name==name)
    .ok_or_else(||Error::new("not_found","Goal command not found"))?;
   commands.remove(index);
   store_command_result(db,&id,&commands)
  },
  Operation::GoalActiveSet{goal:g,active,expected_revision}=>{
   let id=resolve_goal(db,&g)?;
   let changed=db.execute("UPDATE goals SET active=?2,revision=revision+1 WHERE id=?1 AND revision=?3",params![id,active,expected_revision])?;
   if changed!=1{return Err(Error::new("conflict","goal revision changed"));}
   Ok(json!({"goal":goal(db,&id)?}))
  },
  Operation::GoalResourcesSet{goal:g,resources,expected_revision}=>{
   let id=resolve_goal(db,&g)?;
   let changed=db.execute("UPDATE goals SET revision=revision+1 WHERE id=?1 AND revision=?2",params![id,expected_revision])?;
   if changed!=1{return Err(Error::new("conflict","goal revision changed"));}
   db.execute("INSERT INTO goal_resources(goal_id,resources_json) VALUES(?1,?2) ON CONFLICT(goal_id) DO UPDATE SET resources_json=excluded.resources_json",params![id,serde_json::to_string(&resources).expect("resources")])?;
   Ok(json!({"goal":goal(db,&id)?}))
  },
  Operation::GoalGet{goal:g}=>Ok(json!({"goal":goal(db,&resolve_goal(db,&g)?)?})),
  Operation::GoalList{location,after_id,limit,status}=>{
   let ids=if let Some(l)=location {db.prepare("SELECT l.goal_id FROM goal_locations l JOIN goals g ON g.id=l.goal_id WHERE l.host=?1 AND l.path=?2 AND (?3 IS NULL OR l.goal_id>?3) AND (?5 IS NULL OR g.active=?5) ORDER BY l.goal_id LIMIT ?4")?.query_map(params![l.host,l.path,after_id,limit as i64+1,status.active()],|r|r.get(0))?.collect::<mrc_reporting::sqlite::Result<Vec<String>>>()?}else{list_goal_ids(db,after_id,limit,status)?};
   Ok(page(ids.iter().map(|id|Ok(json!(goal(db,id)?))).collect::<Result<_>>()?,limit,"id"))
  }
  Operation::GoalImport{goals}=>{let count=goals.len();for g in goals {
   validate_name(&g.definition.name)?;
   db.execute("INSERT INTO goals(id,name,instructions,scope_id,runtime_ref,revision,model,reasoning_effort,account,active,inline_tool_profiles,policies) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",params![g.id,g.definition.name,g.definition.instructions,g.definition.scope_id,g.definition.runtime_ref,g.revision,g.definition.model,effort(&g.definition.reasoning_effort),g.definition.account,g.active,serde_json::to_string(&g.definition.inline_tool_profiles).expect("inline profiles"),serde_json::to_string(&g.definition.policies).expect("policies")])?;
   if !g.commands.is_empty(){save_commands(db,&g.id,&g.commands)?;}
   locations(db,&g.id,g.definition.locations)?;
   db.execute("INSERT INTO goal_resources(goal_id,resources_json) VALUES(?1,?2)",params![g.id,serde_json::to_string(&g.resources).expect("resources")])?;
  }Ok(json!({"imported":count}))},
  _=>unreachable!("goal operation"),
 }
}
