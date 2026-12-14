use mrc_discovery_protocol as error_test_wire;
#[path="../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Stdio},path::Path};
const TRACE:&str="12345678-1234-4234-8234-123456789abc";
fn call(db:&Path,operation:&str,input:Value)->Value {
 let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-goal")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
 writeln!(child.stdin.take().unwrap(),"{}",json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":operation,"input":input,"config":{"database_path":db}})).unwrap();
 let output=child.wait_with_output().unwrap();
 let value:Value=if output.status.success(){assert!(output.stderr.is_empty());serde_json::from_slice(&output.stdout).unwrap()}else{assert!(output.stdout.is_empty());error_test::terminal(&output.stderr).unwrap()};
 if output.status.code()==Some(2){assert!(value.get("trace_id").is_none());}else{assert_eq!(value["trace_id"],TRACE);}value
}
fn definition(name:&str)->Value {json!({"name":if name.starts_with('/'){name.to_owned()}else{format!("/projects/{name}")},"instructions":"work","scope_id":"opaque-scope","runtime_ref":"frontend","locations":[{"host":"local","path":"/project"}]})}
fn inline_profiles()->Value {json!([{"name":"project-tools","definition":{"tool_binaries":["/project/tool"],"tool_config":{"/project/tool":{"mode":"check"}}}}])}
#[test]
fn commands_are_goal_scoped_and_revision_guarded(){
 let dir=tempfile::tempdir().unwrap();
 let db=dir.path().join("goal.db");call(&db,"database_init",json!({}));
 let first=call(&db,"goal_create",json!({"definition":definition("one")}))["result"]["goal"]["id"].clone();
 let other=call(&db,"goal_create",json!({"definition":definition("two")}))["result"]["goal"]["id"].clone();
 let commands=json!([{"name":"zip","purpose":"Package sources","key":"ctrl+1","command":"make dist"}]);
 let save=json!({"goal":{"id":first},"commands":commands,"expected_revision":0});
 assert_eq!(call(&db,"goal_commands_set",save.clone())["result"]["goal"]["commands"],commands);
 assert_eq!(call(&db,"goal_commands_set",save)["code"],"conflict");
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":first}}))["result"]["goal"]["commands"],commands);
 assert!(call(&db,"goal_get",json!({"goal":{"id":other}}))["result"]["goal"].get("commands").is_none());
}
#[test]
fn single_command_edits_preserve_siblings_order_and_revision_on_rejection() {
 let (_dir,db)=store();
 let created=call(&db,"goal_create",json!({"definition":definition("commands")}))["result"]["goal"].clone();
 let goal=json!({"id":created["id"]});
 let first=json!({"name":"zip","purpose":"Package sources","command":"make dist","key":"f7"});
 let second=json!({"name":"status","purpose":"Show status","command":"git status","key":"f8"});
 let set=|revision,command:&Value| call(&db,"goal_command_set",json!({"goal":goal,"expected_revision":revision,"command":command}));
 let remove=|revision,name:&str| call(&db,"goal_command_remove",json!({"goal":goal,"expected_revision":revision,"name":name}));
 assert_eq!(set(0,&first)["result"]["goal"]["revision"],1);
 assert_eq!(set(1,&second)["result"]["goal"]["commands"],json!([first,second]));
 let mut replacement=first.clone();
 replacement["key"]=json!("F8");
 assert_eq!(set(2,&replacement)["code"],"invalid_request");
 assert_eq!(remove(1,"zip")["code"],"conflict");
 assert_eq!(remove(2,"missing")["code"],"not_found");
 let current=call(&db,"goal_get",json!({"goal":goal}))["result"]["goal"].clone();
 assert_eq!(current["revision"],2);
 assert_eq!(current["commands"],json!([first,second]));
 replacement.as_object_mut().unwrap().remove("key");
 replacement["command"]=json!("make source-zip");
 assert_eq!(set(2,&replacement)["result"]["goal"]["commands"],json!([replacement,second]));
 assert_eq!(remove(3,"zip")["result"]["goal"]["commands"],json!([second]));
 let empty=remove(4,"status")["result"]["goal"].clone();
 assert_eq!(empty["revision"],5);
 assert!(empty.get("commands").is_none());
}

#[test]
fn inline_profiles_round_trip_update_revision_export_and_import(){
 let d=tempfile::tempdir().unwrap();let db=d.path().join("goals.db");call(&db,"database_init",json!({}));
 let mut def=definition("inline");def["inline_tool_profiles"]=inline_profiles();
 let created=call(&db,"goal_create",json!({"definition":def}))["result"]["goal"].clone();let id=created["id"].clone();
 assert_eq!(created["inline_tool_profiles"],inline_profiles());
 let exported=call(&db,"goal_list",json!({"limit":10}))["result"]["entries"].clone();let other=d.path().join("other.db");call(&other,"database_init",json!({}));
 assert!(call(&other,"goal_import",json!({"goals":exported})).get("result").is_some());
 assert_eq!(call(&other,"goal_get",json!({"goal":{"id":id}}))["result"]["goal"],created);
 let mut edited=def.clone();edited["inline_tool_profiles"][0]["definition"]["tool_config"]["/project/tool"]["mode"]=json!("changed");
 let updated=call(&db,"goal_update",json!({"goal":{"id":id},"definition":edited,"expected_revision":0}))["result"]["goal"].clone();
 assert_eq!(updated["revision"],1);assert_eq!(updated["inline_tool_profiles"],edited["inline_tool_profiles"]);
 assert_eq!(call(&db,"goal_update",json!({"goal":{"id":id},"definition":def,"expected_revision":0}))["code"],"conflict");
 let cleared=call(&db,"goal_update",json!({"goal":{"id":id},"definition":definition("inline"),"expected_revision":1}))["result"]["goal"].clone();
 assert_eq!(cleared["revision"],2);assert!(cleared.get("inline_tool_profiles").is_none());
}
#[test]
fn inline_profiles_use_ordinary_validation_without_storage_effects(){
 let d=tempfile::tempdir().unwrap();let db=d.path().join("goals.db");call(&db,"database_init",json!({}));
 let mut def=definition("invalid");def["inline_tool_profiles"]=inline_profiles();def["inline_tool_profiles"][0]["definition"]["tool_binaries"]=json!(["relative"]);
 assert!(call(&db,"goal_create",json!({"definition":def})).get("result").is_none());
 assert!(call(&db,"goal_list",json!({"limit":10}))["result"]["entries"].as_array().unwrap().is_empty());
}
#[test]
fn policy_pins_survive_update_and_export_import_after_format12_upgrade(){
 let (d,db)=store();
 let def=definition("policy");
 let created=call(&db,"goal_create",json!({"definition":def}))["result"]["goal"].clone();
 let selector=json!({"id":created["id"]});
 let sql=rusqlite::Connection::open(&db).unwrap();
 sql.execute_batch("ALTER TABLE goals DROP COLUMN policies; PRAGMA user_version=12;").unwrap();drop(sql);
 assert_eq!(call(&db,"database_init",json!({}))["result"]["schema_version"],13);
 assert_eq!(call(&db,"goal_get",json!({"goal":selector}))["result"]["goal"],created);
 let mut pinned=def.clone();pinned["policies"]=json!([{"document_id":"programming","revision":3}]);
 let updated=call(&db,"goal_update",json!({"goal":selector,"definition":pinned,"expected_revision":0}))["result"]["goal"].clone();
 assert_eq!(updated["policies"],pinned["policies"]);
 let exported=call(&db,"goal_list",json!({"limit":10}))["result"]["entries"].clone();
 let other=d.path().join("other.db");call(&other,"database_init",json!({}));
 assert!(call(&other,"goal_import",json!({"goals":exported})).get("result").is_some());
 assert_eq!(call(&other,"goal_get",json!({"goal":selector}))["result"]["goal"],updated);
 let mut invalid=pinned.clone();invalid["policies"]=json!([{"document_id":"programming","revision":3},{"document_id":"programming","revision":4}]);
 assert!(call(&db,"goal_update",json!({"goal":selector,"definition":invalid,"expected_revision":1})).get("result").is_none());
 let cleared=call(&db,"goal_update",json!({"goal":selector,"definition":def,"expected_revision":1}))["result"]["goal"].clone();
 assert_eq!(cleared["revision"],2);assert!(cleared.get("policies").is_none());
 assert_eq!(call(&db,"goal_create",json!({"definition":{"name":"/second","instructions":"","locations":[],"scope_id":"scope","runtime_ref":"default","policies":pinned["policies"]}}))["result"]["goal"]["policies"],pinned["policies"]);
}
#[test]
fn explicit_format11_upgrade_adds_empty_profiles_and_preserves_goal(){
 let d=tempfile::tempdir().unwrap();let db=d.path().join("goals.db");call(&db,"database_init",json!({}));
 let created=call(&db,"goal_create",json!({"definition":definition("old-format")}))["result"]["goal"].clone();
 let sql=rusqlite::Connection::open(&db).unwrap();sql.execute_batch("ALTER TABLE goals DROP COLUMN policies; ALTER TABLE goals DROP COLUMN inline_tool_profiles; PRAGMA user_version=11;").unwrap();drop(sql);
 let before=std::fs::read(&db).unwrap();assert_eq!(call(&db,"goal_get",json!({"goal":{"id":created["id"]}}))["code"],"unsupported_database");assert_eq!(std::fs::read(&db).unwrap(),before);
 assert_eq!(call(&db,"database_init",json!({}))["result"]["schema_version"],13);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":created["id"]}}))["result"]["goal"],created);
}
fn store()->(tempfile::TempDir,std::path::PathBuf){let d=tempfile::tempdir().unwrap();let db=d.path().join("goals.sqlite");assert_eq!(call(&db,"database_init",json!({"create_only":true}))["result"]["format"],"mrc-goal");(d,db)}
#[test]
fn definitions_revision_location_and_page_have_one_owner(){
 let (_d,db)=store();let first=call(&db,"goal_create",json!({"definition":definition("one")}))["result"]["goal"].clone();
 call(&db,"goal_create",json!({"definition":definition("two")}));
 let page=call(&db,"goal_list",json!({"location":{"host":"local","path":"/project"},"limit":1}))["result"].clone();assert_eq!(page["entries"].as_array().unwrap().len(),1);assert!(page["next_after_id"].is_string());
 let next=call(&db,"goal_list",json!({"after_id":page["next_after_id"],"limit":1}));assert_eq!(next["result"]["entries"].as_array().unwrap().len(),1);assert!(next["result"]["next_after_id"].is_null());
 let updated=call(&db,"goal_update",json!({"goal":{"id":first["id"]},"definition":definition("renamed")}))["result"]["goal"].clone();assert_eq!(updated["revision"],1);assert_eq!(updated["id"],first["id"]);assert_eq!(updated["scope_id"],first["scope_id"]);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"name":"/projects/renamed"}}))["result"]["goal"],updated);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"name":"/projects/one"}}))["code"],"not_found");
 let sql=rusqlite::Connection::open(db).unwrap();assert_eq!(sql.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('activities','scoped_interactions','goal_queues')",[],|r|r.get::<_,i64>(0)).unwrap(),0);
}
#[test]
fn import_preserves_identity_and_revisions_and_conflicts_rollback_the_whole_page(){
 let (_d,db)=store();let mut a=definition("old");a["resources"]=json!({"queue_id":null,"session_id":null,"cron_ids":[]});a["id"]=json!("legacy-id");a["revision"]=json!(7);a["active"]=json!(true);
 assert_eq!(call(&db,"goal_import",json!({"goals":[a]}))["result"]["imported"],1);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":"legacy-id"}}))["result"]["goal"],a);
 let mut b=definition("new");b["id"]=json!("new-id");b["revision"]=json!(2);
 assert_eq!(call(&db,"goal_import",json!({"goals":[b,a]}))["code"],"conflict");
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":"new-id"}}))["code"],"not_found");
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":"legacy-id"}}))["result"]["goal"],a);
}
#[test]
fn create_only_and_input_rejection_preserve_existing_files(){
 let (d,db)=store();let original=std::fs::read(&db).unwrap();assert_eq!(call(&db,"database_init",json!({"create_only":true}))["code"],"file_exists");assert_eq!(std::fs::read(&db).unwrap(),original);
 assert_eq!(call(&d.path().join("missing/db"),"database_init",json!({"create_only":true}))["code"],"database_error");assert!(!d.path().join("missing").exists());
 let uncreated=d.path().join("invalid");assert_eq!(call(&uncreated,"goal_create",json!({"definition":{"name":"/projects/bad"}}))["code"],"invalid_request");assert!(!uncreated.exists());
 assert_eq!(call(&db,"interaction_record",json!({}))["code"],"invalid_request");
}
#[test]
fn side_effect_free_discovery_projects_wire_and_idle_cancel_has_no_storage_effect(){
 let d=tempfile::tempdir().unwrap();
 let out=Command::new(env!("CARGO_BIN_EXE_mrc-goal")).args(["describe","--json"]).current_dir(d.path()).output().unwrap();assert!(out.status.success());assert!(out.stderr.is_empty());
 let discovery:mrc_discovery_protocol::Discovery=mrc_discovery_protocol::codec::decode(&out.stdout,16*1024*1024).unwrap();assert_eq!(discovery.component.id,"mrc-goal");assert_eq!(discovery.contracts[0].request,mrc_wire_session::goal::request_schema());
 let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-goal")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();std::thread::sleep(std::time::Duration::from_millis(50));unsafe{libc::kill(child.id() as i32,libc::SIGTERM);}
 let deadline=std::time::Instant::now()+std::time::Duration::from_secs(2);
 while child.try_wait().unwrap().is_none(){assert!(std::time::Instant::now()<deadline);std::thread::sleep(std::time::Duration::from_millis(10));}
 let out=child.wait_with_output().unwrap();assert_eq!(out.status.code(),Some(1));assert!(out.stdout.is_empty());let v:Value=error_test::terminal(&out.stderr).unwrap();assert_eq!(v["code"],"cancelled");assert!(std::fs::read_dir(d.path()).unwrap().next().is_none());
}

#[test]
fn model_and_reasoning_are_optional_goal_selections(){
 let (_d,db)=store();let mut d=definition("selected");d["model"]=json!("chosen-model");d["reasoning_effort"]=json!("high");
 let created=call(&db,"goal_create",json!({"definition":d}))["result"]["goal"].clone();assert_eq!(created["model"],"chosen-model");assert_eq!(created["reasoning_effort"],"high");
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":created["id"]}}))["result"]["goal"],created);
 assert_eq!(call(&db,"goal_list",json!({"limit":10}))["result"]["entries"][0],created);
 d["model"]=json!("other-model");d["reasoning_effort"]=json!("medium");
 let updated=call(&db,"goal_update",json!({"goal":{"id":created["id"]},"definition":d}))["result"]["goal"].clone();assert_eq!(updated["revision"],1);assert_eq!(updated["model"],"other-model");assert_eq!(updated["reasoning_effort"],"medium");
 let mut imported=updated.clone();imported["id"]=json!("imported");imported["name"]=json!("/projects/imported");assert_eq!(call(&db,"goal_import",json!({"goals":[imported]}))["result"]["imported"],1);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":"imported"}}))["result"]["goal"],imported);
 d["model"]=json!("");assert_eq!(call(&db,"goal_update",json!({"goal":{"id":created["id"]},"definition":d}))["code"],"invalid_request");
 d["model"]=json!("other-model");d["reasoning_effort"]=json!("suspected-good");assert_eq!(call(&db,"goal_update",json!({"goal":{"id":created["id"]},"definition":d}))["code"],"invalid_request");
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":created["id"]}}))["result"]["goal"],updated);
 let cleared=call(&db,"goal_update",json!({"goal":{"id":created["id"]},"definition":definition("selected")}))["result"]["goal"].clone();assert!(cleared.get("model").is_none());assert!(cleared.get("reasoning_effort").is_none());
}

#[test]
fn initialization_rejects_old_format_without_modifying_it(){
 let d=tempfile::tempdir().unwrap();let db=d.path().join("old.sqlite");
 let sql=rusqlite::Connection::open(&db).unwrap();sql.execute_batch("CREATE TABLE goals(id TEXT PRIMARY KEY NOT NULL,name TEXT UNIQUE NOT NULL,instructions TEXT NOT NULL,scope_id TEXT NOT NULL,runtime_ref TEXT NOT NULL,revision INTEGER NOT NULL DEFAULT 0);CREATE TABLE goal_locations(goal_id TEXT NOT NULL REFERENCES goals(id),host TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(goal_id,host,path));CREATE INDEX location_goals ON goal_locations(host,path,goal_id);INSERT INTO goals VALUES('old','old','work','opaque-scope','frontend',7);INSERT INTO goal_locations VALUES('old','local','/project');PRAGMA application_id=1297236807;PRAGMA user_version=1;").unwrap();drop(sql);
 let original=std::fs::read(&db).unwrap();
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":"old"}}))["code"],"unsupported_database");
 assert_eq!(call(&db,"database_init",json!({}))["code"],"unsupported_database");
 assert_eq!(std::fs::read(&db).unwrap(),original);
}

#[test]
fn explicit_v10_upgrade_preserves_goal_instructions_and_associations(){
 let (_d,db)=store();let mut d=definition("migration");
 d["instructions"]=json!("## Work\n\nKeep documents in docs/.\nDestination: host:/srv/λ");
 let created=call(&db,"goal_create",json!({"definition":d}))["result"]["goal"].clone();
 let id=created["id"].clone();
 call(&db,"goal_resources_set",json!({"goal":{"id":id},"expected_revision":0,"resources":{"queue_id":"q","session_id":"s","cron_ids":[]}}));
 call(&db,"goal_path_add",json!({"goal":{"id":id},"definition":{"path":"/tmp","description":"Work","working_directory":true}}));
 call(&db,"default_set",json!({"goal":{"id":id}}));
 let before=call(&db,"goal_get",json!({"goal":{"id":id}}))["result"].clone();
 let paths=call(&db,"goal_path_list",json!({"goal":{"id":id}}))["result"].clone();
 // Reconstitute the preceding layout without altering its contents.
 let sql=rusqlite::Connection::open(&db).unwrap();
 sql.execute_batch("ALTER TABLE goals DROP COLUMN policies; ALTER TABLE goals DROP COLUMN inline_tool_profiles;ALTER TABLE goals RENAME COLUMN instructions TO purpose;PRAGMA user_version=10;").unwrap();drop(sql);
 let bytes=std::fs::read(&db).unwrap();
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":id}}))["code"],"unsupported_database");
 assert_eq!(std::fs::read(&db).unwrap(),bytes);
 assert_eq!(call(&db,"database_init",json!({}))["result"]["schema_version"],13);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":id}}))["result"],before);
 assert_eq!(call(&db,"default_get",json!({}))["result"],before);
 assert_eq!(call(&db,"goal_path_list",json!({"goal":{"id":id}}))["result"],paths);
 assert_eq!(call(&db,"database_init",json!({}))["result"]["schema_version"],13);
 d["instructions"]=json!("");
 assert_eq!(call(&db,"goal_update",json!({"goal":{"id":id},"expected_revision":before["goal"]["revision"],"definition":d}))["result"]["goal"]["instructions"],"");
}

#[test]
fn current_format_initialization_is_repeat_safe(){
 let (_d,db)=store();
 let created=call(&db,"goal_create",json!({"definition":definition("current")}))["result"]["goal"].clone();
 assert_eq!(call(&db,"database_init",json!({}))["result"]["schema_version"],13);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":created["id"]}}))["result"]["goal"],created);
}

#[test]
fn conditional_update_rejects_stale_revision_without_overwriting_definition_or_locations(){
 let (_d,db)=store();
 let original=call(&db,"goal_create",json!({"definition":definition("revision-test")}))["result"]["goal"].clone();
 let mut d=definition("updated");d["locations"]=json!([{"host":"local","path":"/new-location"}]);
 let updated=call(&db,"goal_update",json!({"goal":{"id":original["id"]},"definition":d,"expected_revision":0}))["result"]["goal"].clone();
 assert_eq!(updated["revision"],1);
 assert_eq!(call(&db,"goal_update",json!({"goal":{"id":original["id"]},"definition":definition("stale"),"expected_revision":0}))["code"],"conflict");
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":original["id"]}}))["result"]["goal"],updated);
 assert_eq!(call(&db,"goal_update",json!({"goal":{"id":original["id"]},"definition":d,"expected_revision":-1}))["code"],"invalid_request");
}

#[test]
fn goal_accounts_round_trip_update_clear_and_import() {
 let (_d,db)=store(); let mut d=definition("account-goal");d["account"]=json!("one");
 let created=call(&db,"goal_create",json!({"definition":d}))["result"]["goal"].clone();
 assert_eq!(created["account"],"one");
 d["account"]=json!("two");
 let updated=call(&db,"goal_update",json!({"goal":{"id":created["id"]},"definition":d,"expected_revision":0}))["result"]["goal"].clone();
 assert_eq!(updated["account"],"two");
 let cleared=call(&db,"goal_update",json!({"goal":{"id":created["id"]},"definition":definition("account-goal"),"expected_revision":1}))["result"]["goal"].clone();
 assert!(cleared.get("account").is_none());
 let mut imported=definition("imported-account"); imported["id"]=json!("imported-id");imported["revision"]=json!(3);imported["account"]=json!("three");
 assert_eq!(call(&db,"goal_import",json!({"goals":[imported]}))["result"]["imported"],1);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":"imported-id"}}))["result"]["goal"]["account"],"three");
 let mut invalid=definition("bad-account"); invalid["account"]=json!("");
 assert_eq!(call(&db,"goal_create",json!({"definition":invalid}))["code"],"invalid_request");
}

#[test]
fn default_goal_is_explicit_persistent_and_resolves_to_stable_identity() {
 let (_d,db)=store();
 assert!(call(&db,"default_get",json!({}))["result"]["goal"].is_null());
 let created=call(&db,"goal_create",json!({"definition":definition("chosen")}))["result"]["goal"].clone();
 assert!(call(&db,"default_get",json!({}))["result"]["goal"].is_null());
 assert_eq!(call(&db,"default_set",json!({"goal":{"name":"/projects/chosen"}}))["result"]["goal"],created);
 assert_eq!(call(&db,"default_set",json!({"goal":{"name":"/projects/missing"}}))["code"],"not_found");
 assert_eq!(call(&db,"default_get",json!({}))["result"]["goal"],created);
 let updated=call(&db,"goal_update",json!({"goal":{"id":created["id"]},"definition":definition("renamed")}))["result"]["goal"].clone();
 assert_eq!(call(&db,"default_get",json!({}))["result"]["goal"],updated);
 assert!(call(&db,"default_set",json!({"goal":null}))["result"]["goal"].is_null());
 assert!(call(&db,"default_get",json!({}))["result"]["goal"].is_null());
}

#[test]
fn deletion_removes_locations_and_default_and_missing_goal_fails() {
 let (_dir,db)=store();
 let created=call(&db,"goal_create",json!({"definition":definition("remove")}))["result"]["goal"].clone();
 call(&db,"default_set",json!({"goal":{"name":"/projects/remove"}}));
 assert_eq!(call(&db,"goal_delete",json!({"goal":{"name":"/projects/remove"}}))["result"]["deleted"],1);
 assert_eq!(call(&db,"default_get",json!({}))["result"]["goal"],Value::Null);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":created["id"]}}))["code"],"not_found");
 assert_eq!(call(&db,"goal_delete",json!({"goal":{"name":"/projects/remove"}}))["code"],"not_found");
 let sql=rusqlite::Connection::open(&db).unwrap();
 assert_eq!(sql.query_row("SELECT count(*) FROM goal_locations",[],|r|r.get::<_,i64>(0)).unwrap(),0);
}

#[test]
fn directory_deletion_is_exact_local_and_transactional() {
 let (_dir,db)=store();
 let mut host=[0u8;256];unsafe{assert_eq!(libc::gethostname(host.as_mut_ptr().cast(),host.len()),0);}
 let host=std::str::from_utf8(&host[..host.iter().position(|b|*b==0).unwrap()]).unwrap();
 for (name,h,path) in [("a",host,"/project"),("b",host,"/project"),("child",host,"/project/child"),("other-host","remote-host","/project")] {
  let mut d=definition(name);d["locations"]=json!([{"host":h,"path":path},{"host":h,"path":"/elsewhere"}]);
  call(&db,"goal_create",json!({"definition":d}));
 }
 call(&db,"default_set",json!({"goal":{"name":"/projects/a"}}));
 let sql=rusqlite::Connection::open(&db).unwrap();
 sql.execute_batch("CREATE TRIGGER reject_delete BEFORE DELETE ON goals BEGIN SELECT RAISE(ABORT,'blocked'); END;").unwrap();
 let failure=call(&db,"goal_delete_directory",json!({"path":"/project"}));assert!(failure.get("result").is_none());
 assert_eq!(call(&db,"goal_list",json!({"limit":100}))["result"]["entries"].as_array().unwrap().len(),4);
 assert_eq!(call(&db,"default_get",json!({}))["result"]["goal"]["name"],"/projects/a");
 assert_eq!(call(&db,"goal_list_directory",json!({"path":"/project","limit":100}))["result"]["entries"].as_array().unwrap().len(),2);
 sql.execute_batch("DROP TRIGGER reject_delete;").unwrap();
 assert_eq!(call(&db,"goal_delete_directory",json!({"path":"/project"}))["result"]["deleted"],2);
 assert_eq!(call(&db,"default_get",json!({}))["result"]["goal"],Value::Null);
 let remaining=call(&db,"goal_list",json!({"limit":100}))["result"]["entries"].clone();assert_eq!(remaining.as_array().unwrap().len(),2);
 assert_eq!(sql.query_row("SELECT count(*) FROM goal_locations",[],|r|r.get::<_,i64>(0)).unwrap(),4);
 assert_eq!(call(&db,"goal_delete_directory",json!({"path":"/project"}))["result"]["deleted"],0);
 assert_eq!(call(&db,"goal_delete_directory",json!({"path":"relative"}))["code"],"invalid_request");
}


// Reconstruct the previous format through its actual column names.








#[test]
fn goal_paths_crud_working_directory_marker_and_definition_are_independent() {
 let (dir,db)=store();
 let mut d=definition("/projects/mrc");d["locations"]=json!([]);
 let goal=call(&db,"goal_create",json!({"definition":d}))["result"]["goal"].clone();
 let g=json!({"id":goal["id"]});
 assert_eq!(call(&db,"goal_path_list",json!({"goal":g}))["result"]["entries"],json!([]));
 let local=dir.path().join("not-created");
 let a=call(&db,"goal_path_add",json!({"goal":g,"definition":{"path":local,"working_directory":true,"description":"Main development directory"}}))["result"]["entry"].clone();
 assert!(!local.exists());
 let b=call(&db,"goal_path_add",json!({"goal":g,"definition":{"path":"/var/www/mrc","working_directory":true,"description":"Project live web directory"}}))["result"]["entry"].clone();
 assert_ne!(a["id"],b["id"]);
 assert_eq!(call(&db,"goal_path_get",json!({"goal":g,"path_id":a["id"]}))["result"]["entry"]["working_directory"],false);
 assert_eq!(call(&db,"goal_path_get",json!({"goal":g,"path_id":b["id"]}))["result"]["entry"],b);
 let changed=call(&db,"goal_path_update",json!({"goal":g,"path_id":a["id"],"definition":{"path":"/example/project","working_directory":true}}))["result"]["entry"].clone();
 assert_eq!(changed["id"],a["id"]);assert!(changed.get("description").is_none());
 assert_eq!(call(&db,"goal_path_get",json!({"goal":g,"path_id":b["id"]}))["result"]["entry"]["working_directory"],false);
 let read=call(&db,"goal_get",json!({"goal":g}))["result"]["goal"].clone();
 assert!(read.get("runtime_workdir").is_none());assert_eq!(read["locations"],json!([]));assert_eq!(read["revision"],3);
 // Whole-definition authoring cannot accidentally erase the separate path index.
 call(&db,"goal_update",json!({"goal":g,"definition":d}));
 assert_eq!(call(&db,"goal_path_get",json!({"goal":g,"path_id":a["id"]}))["result"]["entry"],changed);
 assert_eq!(call(&db,"goal_path_remove",json!({"goal":g,"path_id":a["id"]}))["result"]["deleted"],1);
 let entries=call(&db,"goal_path_list",json!({"goal":g}))["result"]["entries"].clone();
 assert_eq!(entries.as_array().unwrap().len(),1);assert_eq!(entries[0]["working_directory"],false);
 assert_eq!(call(&db,"goal_path_get",json!({"goal":g,"path_id":a["id"]}))["code"],"not_found");
 assert_eq!(call(&db,"goal_path_remove",json!({"goal":g,"path_id":a["id"]}))["code"],"not_found");
 call(&db,"goal_delete",json!({"goal":g}));
 let sql=rusqlite::Connection::open(&db).unwrap();assert_eq!(sql.query_row("SELECT count(*) FROM goal_paths",[],|r|r.get::<_,i64>(0)).unwrap(),0);
}

#[test]
fn goal_paths_failures_do_not_lose_working_directory_or_cross_goal_boundaries() {
 let (_dir,db)=store();
 for name in ["a","b"]{call(&db,"goal_create",json!({"definition":definition(name)}));}
 let a=json!({"name":"/projects/a"});let b=json!({"name":"/projects/b"});
 let first=call(&db,"goal_path_add",json!({"goal":a,"definition":{"path":"/first","working_directory":true}}))["result"]["entry"].clone();
 let second=call(&db,"goal_path_add",json!({"goal":a,"definition":{"path":"/second","working_directory":false}}))["result"]["entry"].clone();
 for op in ["goal_path_get","goal_path_remove","goal_path_update"] {
  let mut input=json!({"goal":b,"path_id":first["id"]});if op=="goal_path_update"{input["definition"]=json!({"path":"/elsewhere","working_directory":true});}
  assert_eq!(call(&db,op,input)["code"],"not_found");
 }
 assert_eq!(call(&db,"goal_path_add",json!({"goal":a,"definition":{"path":"/first","working_directory":true}}))["code"],"conflict");
 assert_eq!(call(&db,"goal_path_update",json!({"goal":a,"path_id":second["id"],"definition":{"path":"/first","working_directory":true}}))["code"],"conflict");
 assert_eq!(call(&db,"goal_path_update",json!({"goal":a,"path_id":"missing","definition":{"path":"/unused","working_directory":true}}))["code"],"not_found");
 assert_eq!(call(&db,"goal_path_get",json!({"goal":a,"path_id":first["id"]}))["result"]["entry"],first);
 for path in ["","relative","host:relative","ssh:///missing-host","https://example/path","/bad\npath","/bad\0path","web:/srv/project","ssh://web/srv/project"]{
  assert_eq!(call(&db,"goal_path_add",json!({"goal":a,"definition":{"path":path,"working_directory":true}}))["code"],"invalid_request");
 }
 for path in ["web:/srv/project","ssh://web/srv/project"] {
  assert_eq!(call(&db,"goal_path_update",json!({"goal":a,"path_id":first["id"],"definition":{"path":path,"working_directory":true}}))["code"],"invalid_request");
 }
 assert_eq!(call(&db,"goal_path_get",json!({"goal":a,"path_id":first["id"]}))["result"]["entry"],first);
 for path in ["/local space/project","host:/","user@host:/srv/project","ssh://user@host:2222/srv/project","[::1]:/srv/project"]{
  assert!(call(&db,"goal_path_add",json!({"goal":b,"definition":{"path":path,"working_directory":false}})).get("result").is_some(),"{path}");
 }
 assert_eq!(call(&db,"goal_path_list",json!({"goal":{"name":"/projects/missing"}}))["code"],"not_found");
 assert_eq!(call(&db,"goal_path_list",json!({}))["code"],"invalid_request");
}

#[test]
fn goal_path_index_bound() {
 let (_dir,db)=store();
 let created=call(&db,"goal_create",json!({"definition":definition("paths")}))["result"]["goal"].clone();
 let g=json!({"id":created["id"]});
 for i in 0..64{assert!(call(&db,"goal_path_add",json!({"goal":g,"definition":{"path":format!("/entry/{i}"),"working_directory":i==0}})).get("result").is_some());}
 assert_eq!(call(&db,"goal_path_add",json!({"goal":g,"definition":{"path":"/overflow","working_directory":true}}))["code"],"invalid_request");
 let entries=call(&db,"goal_path_list",json!({"goal":g}))["result"]["entries"].clone();
 assert_eq!(entries.as_array().unwrap().len(),64);assert_eq!(entries.as_array().unwrap().iter().filter(|p|p["working_directory"]==true).count(),1);
}

#[test]
fn hierarchical_names_require_canonical_spelling_on_all_writes() {
 let (_dir,db)=store();
 for name in ["relative","/","//a","/a/","/a//b","/a/./b","/a/../b","/ a","/a ","/a/ b","/a\\b","/a\nb"] {
  let mut d=definition("valid");d["name"]=json!(name);
  assert_eq!(call(&db,"goal_create",json!({"definition":d}))["code"],"invalid_request","{name:?}");
 }
 let mut d=definition("valid");d["name"]=json!(format!("/{}","a".repeat(256)));
 assert_eq!(call(&db,"goal_create",json!({"definition":d}))["code"],"invalid_request");
 let created=call(&db,"goal_create",json!({"definition":definition("/projects/a/development")}))["result"]["goal"].clone();
 let g=json!({"id":created["id"]});
 let entry=call(&db,"goal_path_add",json!({"goal":g,"definition":{"path":"/external/shared","working_directory":true}}))["result"].clone();
 call(&db,"default_set",json!({"goal":g}));
 let created=call(&db,"goal_get",json!({"goal":g}))["result"]["goal"].clone();
 let other=call(&db,"goal_create",json!({"definition":definition("/projects/b/development")}))["result"]["goal"].clone();
 assert!(other["id"].is_string());
 assert_eq!(call(&db,"goal_create",json!({"definition":definition("/projects/a/development")}))["code"],"conflict");
 let mut invalid=definition("valid");invalid["name"]=json!("not/absolute");
 assert_eq!(call(&db,"goal_update",json!({"goal":g,"definition":invalid}))["code"],"invalid_request");
 let mut imported=invalid.clone();imported["id"]=json!("bad-import");imported["revision"]=json!(0);
 let mut valid=definition("/projects/imported");valid["id"]=json!("valid-import");valid["revision"]=json!(0);
 assert_eq!(call(&db,"goal_import",json!({"goals":[valid,imported]}))["code"],"invalid_request");
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":"valid-import"}}))["code"],"not_found");
 assert_eq!(call(&db,"goal_get",json!({"goal":g}))["result"]["goal"],created);
 assert_eq!(call(&db,"goal_update",json!({"goal":g,"definition":definition("/projects/b/development")}))["code"],"conflict");
 let updated=call(&db,"goal_update",json!({"goal":g,"definition":definition("/archive/a/development"),"expected_revision":created["revision"]}))["result"]["goal"].clone();
 let mut expected=created.clone();expected["name"]=json!("/archive/a/development");expected["revision"]=json!(2);
 assert_eq!(updated,expected);
 assert_eq!(call(&db,"default_get",json!({}))["result"]["goal"],updated);
 assert_eq!(call(&db,"goal_path_list",json!({"goal":g}))["result"]["entries"],json!([entry["entry"]]));
 assert_eq!(call(&db,"goal_get",json!({"goal":{"name":"development"}}))["code"],"not_found");
}

#[test]
fn legacy_name_migration_is_explicit_and_preserves_identity() {
 let (_dir,db)=store();
 let created=call(&db,"goal_create",json!({"definition":definition("/projects/original")}))["result"]["goal"].clone();
 // A legacy format-7 record remains readable until explicitly renamed.
 let sql=rusqlite::Connection::open(&db).unwrap();
 sql.execute("UPDATE goals SET name='Old goal' WHERE id=?1",[created["id"].as_str().unwrap()]).unwrap();drop(sql);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"name":"Old goal"}}))["result"]["goal"]["id"],created["id"]);
 call(&db,"database_init",json!({}));
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":created["id"]}}))["result"]["goal"]["name"],"Old goal");
 let migrated=call(&db,"goal_update",json!({"goal":{"id":created["id"]},"definition":definition("/projects/migrated"),"expected_revision":0}))["result"]["goal"].clone();
 let mut expected=created;expected["name"]=json!("/projects/migrated");expected["revision"]=json!(1);
 assert_eq!(migrated,expected);
}

#[test]
fn inactive_goals_preserve_data_filter_before_paging_and_reactivate() {
 let (_dir,db)=store();
 for (id,active) in [("a",true),("b",false),("c",true),("d",false)] {
  let mut entry=definition(id);entry["id"]=json!(id);entry["revision"]=json!(0);entry["active"]=json!(active);
  assert_eq!(call(&db,"goal_import",json!({"goals":[entry]}))["result"]["imported"],1);
 }
 let selector=json!({"id":"a"});
 let path=call(&db,"goal_path_add",json!({"goal":selector,"definition":{"path":"/tmp","working_directory":true}}))["result"].clone();
 let before=call(&db,"goal_get",json!({"goal":selector}))["result"]["goal"].clone();
 let inactive=call(&db,"goal_active_set",json!({"goal":selector,"active":false,"expected_revision":1}))["result"]["goal"].clone();
 let mut expected=before.clone();expected["active"]=json!(false);expected["revision"]=json!(2);
 assert_eq!(inactive,expected);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"name":"/projects/a"}}))["result"]["goal"],inactive);
 assert_eq!(call(&db,"goal_path_get",json!({"goal":selector,"path_id":path["entry"]["id"]}))["result"],path);
 assert_eq!(call(&db,"goal_active_set",json!({"goal":selector,"active":true,"expected_revision":0}))["code"],"conflict");
 assert_eq!(call(&db,"goal_create",json!({"definition":definition("a")}))["code"],"conflict");
 for location in [Value::Null,json!({"host":"local","path":"/project"})] {
  let page=call(&db,"goal_list",json!({"location":location,"limit":1}))["result"].clone();
  assert_eq!(page["entries"][0]["id"],"c");assert!(page["next_after_id"].is_null());
  let page=call(&db,"goal_list",json!({"status":"inactive","location":location,"limit":1}))["result"].clone();
  assert_eq!(page["entries"][0]["id"],"a");assert_eq!(page["next_after_id"],"a");
  let next=call(&db,"goal_list",json!({"status":"inactive","location":location,"after_id":"a","limit":1}))["result"].clone();
  assert_eq!(next["entries"][0]["id"],"b");
  assert_eq!(call(&db,"goal_list",json!({"status":"all","location":location,"limit":10}))["result"]["entries"].as_array().unwrap().len(),4);
 }
 let updated=call(&db,"goal_update",json!({"goal":selector,"definition":definition("a"),"expected_revision":2}))["result"]["goal"].clone();
 assert_eq!(updated["active"],false);
 let active=call(&db,"goal_active_set",json!({"goal":selector,"active":true,"expected_revision":3}))["result"]["goal"].clone();
 assert_eq!(active["active"],true);assert_eq!(active["revision"],4);
 assert_eq!(call(&db,"goal_list",json!({"limit":10}))["result"]["entries"].as_array().unwrap().len(),2);
 for invalid in [json!({"goal":selector,"expected_revision":4}),json!({"goal":selector,"active":null,"expected_revision":4}),json!({"goal":selector,"active":false,"expected_revision":-1})] {
  assert_eq!(call(&db,"goal_active_set",invalid)["code"],"invalid_request");
 }
}



#[test]
fn resources_are_separate_revisioned_associations_without_resource_lookups() {
 let (_dir,db)=store();
 let created=call(&db,"goal_create",json!({"definition":definition("resources")}))["result"]["goal"].clone();
 let empty=json!({"queue_id":null,"session_id":null,"cron_ids":[]});
 assert_eq!(created["resources"],empty);
 let resources=json!({"queue_id":"opaque-queue","session_id":"not-a-live-session","cron_ids":[TRACE]});
 let selector=json!({"id":created["id"]});
 let set=call(&db,"goal_resources_set",json!({"goal":selector,"expected_revision":0,"resources":resources}))["result"]["goal"].clone();
 assert_eq!(set["resources"],resources);assert_eq!(set["revision"],1);assert_eq!(set["id"],created["id"]);
 assert_eq!(set["scope_id"],created["scope_id"]);
 assert_eq!(call(&db,"goal_resources_set",json!({"goal":selector,"expected_revision":0,"resources":empty}))["code"],"conflict");
 assert_eq!(call(&db,"goal_get",json!({"goal":selector}))["result"]["goal"],set);
 let updated=call(&db,"goal_update",json!({"goal":selector,"expected_revision":1,"definition":definition("renamed-resources")}))["result"]["goal"].clone();
 assert_eq!(updated["resources"],resources);assert_eq!(updated["revision"],2);
 let mut replacement=resources.clone();replacement["session_id"]=json!("replacement-session");
 let replaced=call(&db,"goal_resources_set",json!({"goal":{"name":"/projects/renamed-resources"},"expected_revision":2,"resources":replacement}))["result"]["goal"].clone();
 assert_eq!(replaced["resources"],replacement);assert_eq!(replaced["revision"],3);
 let inactive=call(&db,"goal_active_set",json!({"goal":selector,"expected_revision":3,"active":false}))["result"]["goal"].clone();
 assert_eq!(inactive["resources"],replacement);
 assert_eq!(call(&db,"goal_list",json!({"status":"all","limit":16}))["result"]["entries"][0]["resources"],replacement);
 // Import/export retain associations; legacy public imports can omit them.
 let mut imported=inactive.clone();imported["id"]=json!("imported-resources");imported["name"]=json!("/projects/imported-resources");
 assert_eq!(call(&db,"goal_import",json!({"goals":[imported]}))["result"]["imported"],1);
 assert_eq!(call(&db,"goal_get",json!({"goal":{"id":"imported-resources"}}))["result"]["goal"],imported);
 assert_eq!(call(&db,"goal_delete",json!({"goal":selector}))["result"]["deleted"],1);
 let sql=rusqlite::Connection::open(&db).unwrap();
 assert_eq!(sql.query_row("SELECT count(*) FROM goal_resources",[],|r|r.get::<_,i64>(0)).unwrap(),1);
 assert_eq!(sql.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('sessions','queues','flows','crons','scopes')",[],|r|r.get::<_,i64>(0)).unwrap(),0);
}

#[test]
fn resources_admission_and_storage_failures_do_not_advance_revision() {
 let (_dir,db)=store();
 let created=call(&db,"goal_create",json!({"definition":definition("rollback")}))["result"]["goal"].clone();
 let selector=json!({"id":created["id"]});
 let resources=json!({"queue_id":"q","session_id":"s","cron_ids":[]});
 for input in [
  json!({"goal":selector,"resources":resources}),
  json!({"goal":selector,"expected_revision":-1,"resources":resources}),
  json!({"goal":selector,"expected_revision":0,"resources":{"queue_id":"","session_id":null,"cron_ids":[]}})
 ] {assert_eq!(call(&db,"goal_resources_set",input)["code"],"invalid_request");}
 let sql=rusqlite::Connection::open(&db).unwrap();
 sql.execute_batch("CREATE TRIGGER refuse_resource BEFORE INSERT ON goal_resources BEGIN SELECT RAISE(ABORT,'blocked'); END;").unwrap();
 assert!(call(&db,"goal_resources_set",json!({"goal":selector,"expected_revision":0,"resources":resources})).get("result").is_none());
 assert_eq!(call(&db,"goal_get",json!({"goal":selector}))["result"]["goal"],created);
}

#[test]
fn all_earlier_goal_formats_are_rejected_without_migration() {
 for version in 4..10 {
  let (_dir,db)=store();
  let created=call(&db,"goal_create",json!({"definition":definition("old-format")}))["result"]["goal"].clone();
  let sql=rusqlite::Connection::open(&db).unwrap();
  sql.execute_batch(&format!("DROP TABLE goal_resources; PRAGMA user_version={version};")).unwrap();drop(sql);
  let before=std::fs::read(&db).unwrap();
  assert_eq!(call(&db,"database_init",json!({}))["code"],"unsupported_database");
  assert_eq!(call(&db,"goal_get",json!({"goal":{"id":created["id"]}}))["code"],"unsupported_database");
  assert_eq!(std::fs::read(&db).unwrap(),before);
 }
}
