//! Owner defaults exercised through the installed-shape executable interface.
use std::{io::Write, process::{Command, Stdio}};
use serde_json::{json, Value};
fn call(home: &std::path::Path, operation: &str, input: Value, config: Value) -> std::process::Output {
    let mut process = Command::new(env!("CARGO_BIN_EXE_mrc-goal")).arg("invoke")
        .env("XDG_CONFIG_HOME", home.join("config")).env("XDG_DATA_HOME", home.join("data"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(process.stdin.take().unwrap(), "{}", json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":operation,"input":input,"config":config})).unwrap();
    process.wait_with_output().unwrap()
}
fn product(output: std::process::Output) -> Value {
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"].clone()
}
#[test] fn goal_owns_database_and_directory_host_resolution() {
    let dir = tempfile::tempdir().unwrap(); let home = dir.path();
    std::fs::create_dir_all(home.join("data/mrc")).unwrap();
    product(call(home, "database_init", json!({}), json!({"database_path":home.join("data/mrc/goals.sqlite")})));
    let mut host = [0u8; 256]; unsafe { assert_eq!(libc::gethostname(host.as_mut_ptr().cast(), host.len()), 0); }
    let host = std::str::from_utf8(&host[..host.iter().position(|b| *b == 0).unwrap()]).unwrap();
    let definition = json!({"name":"/projects/test","instructions":"","scope_id":"scope","runtime_ref":"default","locations":[{"host":host,"path":"/project"}],"model":"chosen","reasoning_effort":"high","account":"account"});
    product(call(home,"goal_create",json!({"definition":definition}),json!({"database_path":home.join("data/mrc/goals.sqlite")})));
    let before = std::fs::read(home.join("data/mrc/goals.sqlite")).unwrap();
    let page = product(call(home,"goal_list_directory",json!({"path":"/project","limit":100}),json!({"database_path":home.join("data/mrc/goals.sqlite")})));
    assert_eq!(page["entries"].as_array().unwrap().len(), 1);
    assert_eq!(page["entries"][0]["model"],"chosen");
    assert_eq!(std::fs::read(home.join("data/mrc/goals.sqlite")).unwrap(),before);
    assert!(product(call(home,"goal_list_directory",json!({"path":"/project/child","limit":100}),json!({"database_path":home.join("data/mrc/goals.sqlite")})))["entries"].as_array().unwrap().is_empty());
    std::fs::create_dir_all(home.join("config/mrc")).unwrap();
    let database = home.join("custom.sqlite");
    std::fs::write(home.join("config/mrc/goal.json"),json!({"database_path":database}).to_string()).unwrap();
    assert!(!call(home,"database_init",json!({}),json!({})).status.success());
    product(call(home,"database_init",json!({}),json!({"database_path":database})));
    assert!(database.exists());
    assert!(product(call(home,"goal_list_directory",json!({"path":"/project","limit":100}),json!({"database_path":database})))["entries"].as_array().unwrap().is_empty());
}
#[test] fn lookup_does_not_initialize_storage_or_repair_config() {
    let dir = tempfile::tempdir().unwrap(); let home = dir.path();
    let result = call(home,"goal_list_directory",json!({"path":"/project","limit":100}),json!({}));
    assert!(!result.status.success()); assert!(!home.join("data").exists());
    std::fs::create_dir_all(home.join("config/mrc")).unwrap();
    std::fs::write(home.join("config/mrc/goal.json"),r#"{"database_path":"relative"}"#).unwrap();
    assert!(!call(home,"database_init",json!({}),json!({})).status.success());
    assert!(!home.join("data").exists());
}

#[test] fn cli_deletion_requires_confirmation_or_explicit_yes() {
    let dir=tempfile::tempdir().unwrap();let home=dir.path();
    std::fs::create_dir_all(home.join("data/mrc")).unwrap();
    let cfg=home.join("config/mrc");std::fs::create_dir_all(&cfg).unwrap();std::fs::write(cfg.join("config.yaml"),json!({"paths":{"config":cfg,"data":home.join("data/mrc"),"state":home}}).to_string()).unwrap();
    product(call(home,"database_init",json!({}),json!({"database_path":home.join("data/mrc/goals.sqlite")})));
    let mut host=[0u8;256];unsafe{assert_eq!(libc::gethostname(host.as_mut_ptr().cast(),host.len()),0);}
    let host=std::str::from_utf8(&host[..host.iter().position(|b|*b==0).unwrap()]).unwrap();
    for name in ["/projects/one","/projects/two"] {
        product(call(home,"goal_create",json!({"definition":{"name":name,"instructions":"","scope_id":"scope","runtime_ref":"default","locations":[{"host":host,"path":home}]}}),json!({"database_path":home.join("data/mrc/goals.sqlite")})));
    }
    let run=|args:&[&str]|Command::new(env!("CARGO_BIN_EXE_mrc-goal")).args(args).current_dir(home)
        .env("XDG_CONFIG_HOME",home.join("config")).env("XDG_DATA_HOME",home.join("data"))
        .stdin(Stdio::null()).output().unwrap();
    assert!(!run(&["delete","/projects/one"]).status.success());
    assert!(!run(&["delete"]).status.success());
    assert!(!run(&["delete","--bad","--yes"]).status.success());
    assert!(!run(&["delete","--all-in-dir","--yes"]).status.success());
    assert_eq!(product(call(home,"goal_list",json!({"limit":100}),json!({"database_path":home.join("data/mrc/goals.sqlite")})))["entries"].as_array().unwrap().len(),2);
    let out=run(&["delete","/projects/one","--yes"]);assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["deleted"],1);
    let out=run(&["delete","--all","--yes"]);assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["deleted"],1);
    assert!(product(call(home,"goal_list",json!({"limit":100}),json!({"database_path":home.join("data/mrc/goals.sqlite")})))["entries"].as_array().unwrap().is_empty());
}
