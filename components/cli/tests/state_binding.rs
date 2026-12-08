//! State binding uses Setup's public profile result without Auth or Host.
#![cfg(unix)]
mod common;
use serde_json::json;
use std::{os::unix::fs::PermissionsExt,path::Path};

#[test]
fn stored_state_profile_without_auth_default_uses_current_resource() {
    let directory=tempfile::tempdir().unwrap();
    let setup=directory.path().join("mrc-setup");
    std::fs::write(&setup,include_str!("fixtures/setup-no-state.py")).unwrap();
    let state=directory.path().join("state-fixture");
    std::fs::write(&state,common::advertise(include_str!("fixtures/attachment-state.py"),&common::state_discovery())).unwrap();
    let auth=directory.path().join("mrc-auth");
    std::fs::write(&auth,"#!/usr/bin/python3\nimport pathlib,sys\npathlib.Path(__file__).with_suffix('.called').touch()\nsys.exit(1)\n").unwrap();
    for executable in [&setup,&state,&auth] {
        std::fs::set_permissions(executable,std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    // Give the child test a private PATH without mutating this test process's
    // environment while other runtime threads may be reading it.
    let paths=std::iter::once(directory.path().to_owned()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())).collect::<Vec<_>>();
    let output=std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact","state_binding_worker","--ignored","--nocapture"])
        .env("MRC_BINDING_WORKER",directory.path())
        .env("PATH",std::env::join_paths(paths).unwrap()).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(!directory.path().join("mrc-auth.called").exists());
}

#[tokio::test]
#[ignore="child helper, launched by stored_state_profile_without_auth_default_uses_current_resource"]
async fn state_binding_worker() {
    use mrc_cli::{state_commands,command_frontend::{Catalogue,Resolution}};
    let directory=std::env::var("MRC_BINDING_WORKER").expect("private child fixture");
    let directory=Path::new(&directory);
    let goal=serde_json::from_value(json!({"id":"goal","revision":1,"name":"test","instructions":"test","locations":[],
        "scope_id":"goal-scope","runtime_ref":"test","resources":{"session_id":"session-goal","queue_id":"queue-goal","flow_ids":[],"cron_ids":[]}})).unwrap();
    assert!(state_commands::resolve(directory,&goal,&directory.join("auth")).await.unwrap().is_none());
    let mut catalogue=Catalogue::default();
    for (store,count) in [("a.json",1),("b.json",2)] {
        let database=directory.join(store);
        std::fs::write(&database,json!({"ordinal":count}).to_string()).unwrap();
        let context=json!({"endpoint":{"command":"/unused/context","args":[]},"policies":[],"config":{
            "state":{"endpoint":{"command":"/inaccessible/execution/bin state","args":["invoke"],
                "client":{"command":directory.join("state-fixture"),"args":[]}},"config":{"database_path":database}},
            "replay_format":"openai_responses_v1","budget_bytes":100000,"max_source_bytes":1000000,
            "history_page_size":10,"max_history_interactions":100}});
        std::fs::write(directory.join("context-fixture.json"),context.to_string()).unwrap();
        catalogue.unbind("state");
        let (commands,config)=state_commands::resolve(directory,&goal,&directory.join("auth")).await.unwrap().unwrap();
        assert_eq!(config["database_path"],json!(database));
        catalogue.bind_endpoint("state",commands,config);
        let Some(Resolution::Invoke(call))=catalogue.resolve(r#"/bin state history_index {"scope_id":"goal-scope","after_ordinal":0}"#) else {panic!("query")};
        assert!(call.execute().await.contains(&format!("\"count\": {count}")));
    }
    std::fs::remove_file(directory.join("context-fixture.json")).unwrap();
    catalogue.unbind("state");
    assert!(state_commands::resolve(directory,&goal,&directory.join("auth")).await.unwrap().is_none());
    assert!(catalogue.independent("/bin state history_index {}"));
    assert!(matches!(catalogue.resolve("/bin state history_index {}"),Some(Resolution::Display(_))));
    for name in ["a.calls","b.calls"] {
        assert_eq!(std::fs::read_to_string(directory.join(name)).unwrap(),"history_index\n");
    }
}
