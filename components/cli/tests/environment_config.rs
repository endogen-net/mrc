//! Configuration-only acceptance fixtures: no provider calls or service processes.
use std::{fs,path::Path,process::Command};
use serde_json::json;
fn cli(root:&Path)->Command{
 let mut c=Command::new(env!("CARGO_BIN_EXE_mrc-cli"));
 c.env("HOME",root).env("XDG_CONFIG_HOME",root.join("config"))
  .env("XDG_DATA_HOME",root.join("data")).env("XDG_STATE_HOME",root.join("state"))
  .env("MRC_REGISTRY_PATH",root.join("registry/environments.yaml"))
  .env_remove("MRC_ENTRY_PATH").env_remove("MRC_ENTRY_NAME").env_remove("MRC_EMERGENCY_STATE_HOME");c
}
fn entry(root:&Path,path:&Path,tag:&str){
 fs::create_dir_all(path.parent().unwrap()).unwrap();
 fs::write(path,serde_json::to_vec(&json!({"paths":{"config":root.join(tag),"runtime_profile_dir":root.join(format!("{tag}/profiles")),"tool_profile_dir":root.join(format!("{tag}/tools"))},
 "resources":{"goal":{"database_path":root.join(format!("{tag}/existing-goals.sqlite"))},"state":{"database_path":root.join(format!("{tag}/existing-state.sqlite"))},"auth":{"directory":root.join(format!("{tag}/auth"))},"host":{"socket_path":root.join(format!("{tag}/host.sock"))},"broker":{"socket_path":root.join(format!("{tag}/broker.sock"))},"cli":{"prompt_history_dir":root.join(format!("{tag}/prompts")),"exec_stats_path":root.join(format!("{tag}/stats.sqlite"))}}})).unwrap()).unwrap();
}
#[test]fn registry_selection_inventory_and_direct_override_do_not_launch_or_create_stores(){
 let d=tempfile::tempdir().unwrap();let root=d.path();let registry=root.join("registry/environments.yaml");let ordinary=root.join("entries/ordinary.yaml");let wizard=root.join("entries/wizard.yaml");
 entry(root,&ordinary,"ordinary");entry(root,&wizard,"wizard");fs::create_dir_all(registry.parent().unwrap()).unwrap();
 fs::write(&registry,json!({"default":"wizard","environments":{"ordinary":{"config":ordinary,"launcher":"/not/executed"},"wizard":{"config":wizard,"launcher":"/not/executed/either"}}}).to_string()).unwrap();
 let inventory=cli(root).arg("environments").output().unwrap();assert!(inventory.status.success(),"{}",String::from_utf8_lossy(&inventory.stderr));assert!(String::from_utf8_lossy(&inventory.stdout).contains("wizard\t"));assert!(String::from_utf8_lossy(&inventory.stdout).contains("default"));
 let described=cli(root).args(["keybindings","--json"]).output().unwrap();assert!(described.status.success(),"{}",String::from_utf8_lossy(&described.stderr));
 fs::write(&registry,"broken: [").unwrap();
 let explicit=cli(root).arg("--environment-config").arg(&ordinary).args(["keybindings","--json"]).output().unwrap();assert!(explicit.status.success(),"{}",String::from_utf8_lossy(&explicit.stderr));
 assert!(!cli(root).args(["keybindings","--json"]).output().unwrap().status.success());
 for name in ["ordinary","wizard"] {assert!(!root.join(name).exists(),"store/config directories must not be created by reads");}
}
#[test]fn ordinary_init_is_explicit_and_refuses_legacy_without_registry(){
 let d=tempfile::tempdir().unwrap();let root=d.path();let legacy=root.join("config/mrc/config.yaml");fs::create_dir_all(legacy.parent().unwrap()).unwrap();fs::write(&legacy,"legacy unchanged").unwrap();
 let output=cli(root).arg("init-config").output().unwrap();assert!(!output.status.success());assert!(String::from_utf8_lossy(&output.stderr).contains("migrate"));assert_eq!(fs::read_to_string(&legacy).unwrap(),"legacy unchanged");
 fs::remove_file(legacy).unwrap();
 let output=cli(root).arg("init-config").output().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let registry=mrc_entry_config::collection::Collection::read(&root.join("registry/environments.yaml")).unwrap().unwrap();assert_eq!(registry.default.as_deref(),Some("ordinary"));assert!(registry.get("ordinary").unwrap().entry.is_file());
}
