use std::process::Command;

#[test]
fn bare_setup_points_to_wizard_without_creating_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_mrc-setup"))
        .env("XDG_CONFIG_HOME", dir.path()).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout).unwrap().contains("mrc-wizard --install"));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn failed_runtime_discovery_exits_nonzero() {
    let dir=tempfile::tempdir().unwrap();
    let file=dir.path().join("check.json");
    let mut runtime:serde_json::Value=serde_json::from_str(include_str!("../examples/runtime.json")).unwrap();
    let endpoint=serde_json::json!({"command":dir.path().join("missing-component"),"args":["invoke"]});
    runtime["auth_endpoint"]=endpoint.clone();runtime["run_endpoint"]=endpoint.clone();
    runtime["execution"]["turn_endpoint"]=endpoint.clone();runtime["execution"]["execute_endpoint"]=endpoint;
    runtime["context"]=serde_json::Value::Null;
    if let Some(object)=runtime.as_object_mut(){object.remove("recording");}
    std::fs::write(&file,serde_json::to_vec(&runtime).unwrap()).unwrap();
    let out=Command::new(env!("CARGO_BIN_EXE_mrc-setup"))
        .env("MRC_REGISTRY_PATH",dir.path().join("absent-registry.yaml"))
        .env_remove("MRC_ENTRY_PATH").args(["check-runtime"]).arg(&file).output().unwrap();
    assert_eq!(out.status.code(),Some(1),"{}",String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("[FAIL]"));
}
