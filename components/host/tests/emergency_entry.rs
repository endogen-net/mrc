//! Real entry processes with private state; no daemon, provider or credentials.
use std::{fs, process::Command};
fn command(state:&std::path::Path)->Command {
 let mut command=Command::new(env!("CARGO_BIN_EXE_mrcd"));
 command.env_remove("MRC_ERROR_SOCKET").env("XDG_STATE_HOME",state).env("XDG_DATA_HOME",state.join("data"));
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
fn missing_listener_parent_is_journaled_at_entry(){
 let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("absent/host.sock");
 let output=command(dir.path()).arg("--socket").arg(&socket).output().unwrap();
 assert!(!output.status.success());
 let entries=records(dir.path());assert_eq!(entries[0]["code"],"listener_start_failed");
 assert_eq!(entries[0]["facts"]["native"]["errno"],2);
 assert_eq!(entries[0]["facts"]["socket"],socket.to_str().unwrap());
}
#[test]
fn invalid_listener_configuration_is_journaled(){
 let dir=tempfile::tempdir().unwrap();
 let output=command(dir.path()).args(["--socket","relative.sock"]).output().unwrap();
 assert!(!output.status.success());assert_eq!(records(dir.path())[0]["code"],"listener_start_failed");
}
