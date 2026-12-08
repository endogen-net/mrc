//! Real entry processes with private state; no daemon, provider or credentials.
use std::{fs, process::Command};
mod common;
fn command(state:&std::path::Path)->Command {
 let mut command=Command::new(env!("CARGO_BIN_EXE_mrc-cli"));
 command.env("XDG_CONFIG_HOME",state.join("config")).env_remove("MRC_ERROR_SOCKET").env("XDG_STATE_HOME",state);
 command
}
fn records(state:&std::path::Path)->Vec<serde_json::Value>{
 let paths=fs::read_dir(state.join("mrc/emergency")).unwrap().collect::<Result<Vec<_>,_>>().unwrap();
 assert_eq!(paths.len(),1);
 fs::read_to_string(paths[0].path()).unwrap().lines().map(|line|serde_json::from_str(line).unwrap()).collect()
}
#[test]
fn invalid_entry_records_locally_without_error_service_and_excludes_argument_bytes(){
 let dir=tempfile::tempdir().unwrap();
 let output=command(dir.path()).arg("--unknown-option=credential-sentinel").output().unwrap();
 assert_eq!(output.status.code(),Some(2));
 let journal=records(dir.path());assert_eq!(journal.len(),1);
 assert_eq!(journal[0]["code"],"invalid_cli");assert_eq!(journal[0]["phase"],"startup");
 assert!(journal[0]["facts"]["source_exclusion"].is_string());
 assert!(!serde_json::to_string(&journal).unwrap().contains("credential-sentinel"));
 assert!(!String::from_utf8_lossy(&output.stderr).contains("credential-sentinel"));
}
#[test]
fn help_is_not_an_emergency(){
 let dir=tempfile::tempdir().unwrap();
 let output=command(dir.path()).arg("--help").output().unwrap();
 assert!(output.status.success());assert!(!dir.path().join("mrc").exists());
}
#[test]
fn invalid_observer_configuration_is_preserved_before_startup(){
 let dir=tempfile::tempdir().unwrap();
 let output=command(dir.path()).env("MRC_ERROR_SOCKET","relative.sock").arg("--help").output().unwrap();
 assert!(!output.status.success());
 let journal=records(dir.path());assert_eq!(journal[0]["code"],"observer_configuration_failed");
 assert!(journal[0]["facts"]["native"].is_object());
}
#[test]
fn unavailable_journal_is_explicit_without_fallback_or_changed_rejection(){
 let dir=tempfile::tempdir().unwrap();let state=dir.path().join("file");fs::write(&state,b"preserve").unwrap();
 let output=command(&state).arg("--unknown-option").output().unwrap();
 assert_eq!(output.status.code(),Some(2));
 assert!(String::from_utf8_lossy(&output.stderr).contains("Emergency journal write failed; retention unconfirmed"));
 assert_eq!(fs::read(&state).unwrap(),b"preserve");
 assert_eq!(fs::read_dir(dir.path()).unwrap().count(),1);
}

#[test]
fn missing_host_selection_is_an_entry_configuration_failure(){
 let dir=tempfile::tempdir().unwrap();
 let output=command(dir.path()).args(["start","/test"]).output().unwrap();
 assert!(!output.status.success());
 assert_eq!(records(dir.path())[0]["code"],"client_configuration_failed");
}
#[test]
fn invalid_local_preferences_are_journaled_before_any_runtime(){
 let dir=tempfile::tempdir().unwrap();let config=dir.path().join("config/mrc");
 fs::create_dir_all(&config).unwrap();fs::write(config.join("config.yaml"),format!("paths: {{config: {0}, data: {0}, state: {1}}}\nunknown_setting: true\n",config.display(),dir.path().join("mrc").display())).unwrap();
 let output=command(dir.path()).env("XDG_CONFIG_HOME",dir.path().join("config"))
  .args(["--host","/unused/host.sock","start","/test"]).output().unwrap();
 assert!(!output.status.success());
 let entries=records(dir.path());assert_eq!(entries[0]["code"],"client_preparation_failed");
 assert!(entries[0]["facts"]["failure"]["facts"]["native"].is_object());
}
#[test]
fn unavailable_host_is_recorded_with_native_connection_facts(){
 use std::os::unix::fs::PermissionsExt;
 let dir=tempfile::tempdir().unwrap();let goal=dir.path().join("goal");
 fs::write(&goal,common::advertise(r#"#!/usr/bin/python3
import json,sys
r=json.load(sys.stdin)
g=dict(id='test-goal',revision=0,active=True,name='/test',instructions='',locations=[],scope_id='test',runtime_ref='test')
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(goal=g))))
"#,&common::goal_discovery())).unwrap();fs::set_permissions(&goal,fs::Permissions::from_mode(0o700)).unwrap();
 let config=dir.path().join("config/mrc");fs::create_dir_all(&config).unwrap();fs::write(config.join("config.yaml"),serde_json::json!({"paths":{"config":config,"data":config,"state":dir.path().join("mrc")}}).to_string()).unwrap();
 let output=command(dir.path()).env("XDG_CONFIG_HOME",dir.path().join("config"))
  .args(["--host",dir.path().join("absent.sock").to_str().unwrap(),"--goal-binary",goal.to_str().unwrap(),"start","/test"]).output().unwrap();
 assert!(!output.status.success());
 let entries=records(dir.path());assert_eq!(entries[0]["code"],"client_preparation_failed");
 assert_eq!(entries[0]["facts"]["failure"]["facts"]["native"]["errno"],2);
}
