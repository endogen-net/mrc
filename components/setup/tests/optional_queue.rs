use protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Optional Queue must not be a prerequisite of Setup's default tool selection.
use std::{io::Write,os::unix::fs::PermissionsExt,process::{Command,Stdio}};
use serde_json::{Value,json};
#[test]
fn default_tools_resolve_without_a_queue_executable_or_binding() {
 let d=tempfile::tempdir().unwrap();let bin=d.path().join("bin");let profiles=d.path().join("tools");std::fs::create_dir(&bin).unwrap();std::fs::create_dir(&profiles).unwrap();
 for name in ["exec","files","git","code","artifact","goal","host","broker","understanding","setup","inform"] {
  let file=bin.join(format!("mrc-tool-{name}"));std::fs::write(&file,b"#!/bin/sh\nexit 99\n").unwrap();std::fs::set_permissions(file,std::fs::Permissions::from_mode(0o700)).unwrap();
 }
 for name in ["mrc-run-scratch","mrc-goal-scratch","mrc-tool-compare"] {std::os::unix::fs::symlink("/bin/true",bin.join(name)).unwrap();}
 std::fs::write(profiles.join("default-tools.json"),serde_json::to_vec(&json!({"builtin":"default-tools","tool_settings":"compiled-in","description":"test"})).unwrap()).unwrap();
 let request=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"tool_profile_get","input":{"directory":profiles,"name":"default-tools"},"config":{"builtin":{"host":"/host.sock","broker":"/broker.sock","goal_database":"/goals.sqlite","runtime_directory":profiles}}});
 let invoke=||{
  let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-setup")).arg("invoke").env("PATH",&bin).env("XDG_DATA_HOME",d.path().join("data")).env("XDG_STATE_HOME",d.path().join("state")).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
  writeln!(child.stdin.take().unwrap(),"{request}").unwrap();child.wait_with_output().unwrap()
 };
 let output=invoke();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let product:Value=serde_json::from_slice(&output.stdout).unwrap();let paths=product["result"]["definition"]["tool_binaries"].as_array().unwrap();assert_eq!(paths.len(),14);assert!(!paths.iter().any(|p|p.as_str().unwrap().ends_with("mrc-tool-queue")));
 // Default tools bind both Scratch owners and Compare.
 for (binary,kind) in [("mrc-run-scratch","run"),("mrc-goal-scratch","goal"),("mrc-tool-compare","compare")] {
  let path=paths.iter().find(|p|p.as_str().unwrap().ends_with(binary)).expect("default Scratch tool").as_str().unwrap();
  assert_eq!(product["result"]["definition"]["tool_config"][path]["scratch"]["kind"],kind);
 }
 // Explicit required tools still fail if missing: this is not silent discovery.
 std::fs::remove_file(bin.join("mrc-tool-code")).unwrap();let output=invoke();assert!(!output.status.success());let error:Value=error_test::terminal(&output.stderr).unwrap();assert_eq!(error["code"],"endpoint_spawn_failed");
}
