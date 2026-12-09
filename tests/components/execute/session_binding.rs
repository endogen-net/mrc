//! Session context uses ordinary discovery metadata, not tool-name or Goal inference.
use mrc_execute::{Host, contract::Call};
use serde_json::json;
use std::{collections::BTreeMap, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

fn tool(dir: &Path, binding: bool) -> String {
    let path=dir.join("echo-config.py");
    let description=json!({"version":1,"name":"echo_config","description":"Fixture config echo",
        "parameters":{"type":"object"},"working_directory_config":"execution.cwd"});
    let mut description=description;
    if binding {description["host_session_config"]=json!("runtime.current_session_id");}
    std::fs::write(&path,format!(r#"#!/usr/bin/python3
import json,sys
r=json.load(sys.stdin)
result=dict(tools=[json.loads({description:?})]) if r['operation']=='describe_tools' else r['config']
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
"#,description=description.to_string())).unwrap();
    std::fs::set_permissions(&path,std::fs::Permissions::from_mode(0o700)).unwrap();
    path.to_str().unwrap().into()
}

async fn host(path: &str, cancel: &CancellationToken) -> Host {
    let (host,_)=Host::discover("12345678-1234-4234-8234-123456789abc".parse().unwrap(),
        vec![path.into()],Duration::from_secs(5),None,vec![],cancel).await.unwrap();
    host
}

fn call() -> Call {
    Call{id:"one".into(),name:"echo_config".into(),arguments:json!({})}
}

#[tokio::test]
async fn explicit_session_overrides_only_declared_binding_and_preserves_siblings() {
    for binding in [false,true] {
        let dir=tempfile::tempdir().unwrap();
        let path=tool(dir.path(),binding);
        let cancel=CancellationToken::new();
        let mut host=host(&path,&cancel).await;
        let config=json!({"runtime":{"current_session_id":"configured-session","socket_path":"/selected/socket"},
            "execution":{"cwd":"/configured","other":true},"unrelated":42});
        host.configure(BTreeMap::from([(path,config)]),Default::default(),
            Some("/remote-only/project".into()),Some("explicit-session-not-a-goal".into())).unwrap();
        let batch=host.execute(&[call()],&cancel,None).await;
        assert!(batch.failure.is_none(),"{batch:?}");
        let config=&batch.results[0].response.as_ref().unwrap()["result"];
        assert_eq!(config["runtime"]["current_session_id"],if binding {"explicit-session-not-a-goal"} else {"configured-session"});
        assert_eq!(config["runtime"]["socket_path"],"/selected/socket");
        assert_eq!(config["execution"],json!({"cwd":"/remote-only/project","other":true}));
        assert_eq!(config["unrelated"],42);
        assert!(config.get("runtime.current_session_id").is_none());
    }
}

#[tokio::test]
async fn absent_session_does_not_create_or_replace_tool_context() {
    for config in [json!({}),json!({"runtime":{"current_session_id":"configured-session"}})] {
        let dir=tempfile::tempdir().unwrap();
        let path=tool(dir.path(),true);
        let cancel=CancellationToken::new();
        let mut host=host(&path,&cancel).await;
        host.configure(BTreeMap::from([(path,config.clone())]),Default::default(),None,None).unwrap();
        let batch=host.execute(&[call()],&cancel,None).await;
        assert!(batch.failure.is_none(),"{batch:?}");
        assert_eq!(batch.results[0].response.as_ref().unwrap()["result"],config);
    }
}

#[tokio::test]
async fn scalar_or_array_intermediate_is_rejected_before_tool_invocation() {
    for runtime in [json!(null),json!("selected"),json!([])] {
        let dir=tempfile::tempdir().unwrap();
        let path=tool(dir.path(),true);
        let cancel=CancellationToken::new();
        let mut host=host(&path,&cancel).await;
        host.configure(BTreeMap::from([(path,json!({"runtime":runtime}))]),Default::default(),None,Some("session".into())).unwrap();
        let batch=host.execute(&[call()],&cancel,None).await;
        assert!(batch.results.is_empty());
        let failure=batch.failure.unwrap();
        assert_eq!(failure.code,"tool_request_invalid");
        assert!(!failure.effects_uncertain);
    }
}

#[tokio::test]
async fn missing_nested_objects_are_created_for_declared_bindings() {
    let dir=tempfile::tempdir().unwrap();
    let path=tool(dir.path(),true);
    let cancel=CancellationToken::new();
    let mut host=host(&path,&cancel).await;
    host.configure(Default::default(),Default::default(),Some("/selected/workdir".into()),Some("session".into())).unwrap();
    let batch=host.execute(&[call()],&cancel,None).await;
    assert!(batch.failure.is_none(),"{batch:?}");
    assert_eq!(batch.results[0].response.as_ref().unwrap()["result"],
        json!({"runtime":{"current_session_id":"session"},"execution":{"cwd":"/selected/workdir"}}));
}
