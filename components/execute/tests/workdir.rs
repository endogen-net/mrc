use mrc_execute::{Host, contract::Call};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

async fn discover(paths: Vec<PathBuf>) -> Host {
    Host::discover(
        "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
        paths,
        Duration::from_secs(5),
        None,
        vec![],
        &CancellationToken::new(),
    )
    .await
    .unwrap()
    .0
}
async fn invoke(host: &mut Host, id: &str, name: &str, arguments: Value) -> Value {
    let batch = host
        .execute(
            &[Call {
                id: id.into(),
                name: name.into(),
                arguments,
            }],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert!(batch.failure.is_none(), "{:?}", batch.failure);
    batch.results[0].response.clone().unwrap()
}

#[tokio::test]
async fn directory_binding_is_declarative_preserves_other_config_and_does_not_probe_remote_path() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("custom-tool");
    fs::write(&tool,r#"#!/usr/bin/python3
import json,sys
r=json.load(sys.stdin)
if r['operation']=='describe_tools':
 result=dict(tools=[dict(version=1,name='custom',description='custom',parameters=dict(type='object'),working_directory_config='project_root'),dict(version=1,name='unrelated',description='unrelated',parameters=dict(type='object'))])
else:
 result=r['config']
p=dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],result=result)
if r.get('request_id'): p['request_id']=r['request_id']
print(json.dumps(p))
"#).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let mut host = discover(vec![tool.clone()]).await;
    let configs = BTreeMap::from([(
        tool.to_str().unwrap().into(),
        json!({"project_root":"/profile/default","other":true}),
    )]);
    host.configure(
        configs.clone(),
        Default::default(),
        Some("/remote-only/project".into()),
        None,
    )
    .unwrap();
    let result = invoke(&mut host, "1", "custom", json!({})).await;
    assert_eq!(
        result["result"],
        json!({"project_root":"/remote-only/project","other":true})
    );
    let result = invoke(&mut host, "2", "unrelated", json!({})).await;
    assert_eq!(
        result["result"],
        json!({"project_root":"/profile/default","other":true})
    );
    host.configure(configs, Default::default(), None, None).unwrap();
    assert_eq!(
        invoke(&mut host, "3", "custom", json!({})).await["result"]["project_root"],
        "/profile/default"
    );
}

fn build_tool(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let manifest = root.join("tools").join(name).join("Cargo.toml");
    let output = Command::new(env!("CARGO"))
        .args(["build", "--locked", "--offline", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.parent().unwrap().join("target"))
        .join(format!("debug/mrc-tool-{name}"))
}

#[tokio::test]
async fn filesystem_and_shell_tools_use_selected_directory_and_keep_explicit_command_override() {
    let dir = tempfile::tempdir().unwrap();
    let explicit = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("marker"), "selected workspace").unwrap();
    let exec = build_tool("exec");
    let files = build_tool("files");
    let mut host = discover(vec![exec.clone(), files.clone()]).await;
    let configs = BTreeMap::from([
        (
            exec.to_str().unwrap().into(),
            json!({"default_cwd":"/missing-profile-default"}),
        ),
        (
            files.to_str().unwrap().into(),
            json!({"cwd":"/missing-profile-default"}),
        ),
    ]);
    host.configure(
        configs.clone(),
        Default::default(),
        Some(dir.path().to_str().unwrap().into()),
        None,
    )
    .unwrap();
    let result = invoke(&mut host, "read", "read", json!({"path":"marker"})).await;
    assert_eq!(result["result"]["content"], "selected workspace");
    let result=invoke(&mut host,"exec","exec",json!({"command":format!("test \"$PWD\" = '{}'",dir.path().display()),"max_output_bytes":1024})).await;
    assert_eq!(result["result"]["command_success"], true, "{result}");
    let result=invoke(&mut host,"override","exec",json!({"command":format!("test \"$PWD\" = '{}'",explicit.path().display()),"cwd":explicit.path(),"max_output_bytes":1024})).await;
    assert_eq!(result["result"]["command_success"], true, "{result}");
    host.configure(
        configs,
        Default::default(),
        Some(dir.path().join("missing").to_str().unwrap().into()),
        None,
    )
    .unwrap();
    let batch = host
        .execute(
            &[Call {
                id: "missing".into(),
                name: "exec".into(),
                arguments: json!({"command":"pwd","max_output_bytes":1024}),
            }],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert!(
        batch.failure.is_some()
            || batch.results[0].response.as_ref().is_some_and(
                |response| response["result"]["operation_status"] == "failed"
                    && response["result"].get("error").is_some()
            ),
        "{batch:?}"
    );
}
