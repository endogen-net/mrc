use mrc_cli::{aliases::Aliases, foreground, ui_commands::Context};
use mrc_entry_config::collection::Destination;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tempfile::tempdir;

fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn configured_aliases_build_exact_inputs_and_never_reinterpret_prompt_text() {
    let d = tempdir().unwrap();
    fs::write(
        d.path().join("commands.yaml"),
        r#"
/zip: {call: /cli submit_prompt, input: {text: "produce a zip of sources and put it in /tmp/"}}
/ask: {call: /cli submit_prompt, input: {text: {from: arguments}}}
/peek: {call: /bin host session_execution, input: {session_id: {from: session_id}}}
/quota: null
"#,
    )
    .unwrap();
    let a = Aliases::load(d.path()).unwrap();
    let c = Context {
        cli: mrc_cli::client::trace(),
        run: None,
        session: Some("s"),
        queue: None,
        goal: "g",
    };
    assert_eq!(
        a.expand("/zip", c).unwrap(),
        r#"/cli submit_prompt {"text":"produce a zip of sources and put it in /tmp/"}"#
    );
    assert_eq!(
        a.expand("/ask /steer  \"hi\"", c).unwrap(),
        r#"/cli submit_prompt {"text":"/steer  \"hi\""}"#
    );
    assert_eq!(
        a.expand("/peek", c).unwrap(),
        r#"/bin host session_execution {"session_id":"s"}"#
    );
    assert!(a.expand("/zip extra", c).is_err());
    assert!(a.expand("/quota", c).is_err());
    assert!(a.expand("/cancel", c).is_err());
    assert!(a.needs_activity("/cancel"));
    fs::write(d.path().join("commands.yaml"), "/ask: {call: /ask}\n").unwrap();
    assert!(Aliases::load(d.path()).is_err());
}

#[tokio::test]
async fn foreground_passes_destination_and_source_separately() {
    let d = tempdir().unwrap();
    let launcher = d.path().join("receiver");
    let entry = d.path().join("bunny.yaml");
    script(
        &launcher,
        r#"#!/bin/sh
test "$#" = 0 && test "$MRC_ENTRY_NAME" = bunny && test -f "$MRC_SOURCE_HANDOFF" || exit 2
cat "$MRC_SOURCE_HANDOFF" > "$MRC_ENTRY_PATH.received"
"#,
    );
    let origin = serde_json::json!({"version":1,"entry_name":"ordinary","entry_path":"/cfg/ordinary.yaml","goal":{"id":"goal"},"activity_id":"work"});
    let file = foreground::write_context(&origin).unwrap();
    assert_eq!(
        file.as_file().metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut child =
        foreground::spawn_runtime("bunny", &Destination { entry, launcher }, file.path()).unwrap();
    assert!(child.wait().await.unwrap().success());
    let received: serde_json::Value =
        serde_json::from_slice(&fs::read(d.path().join("bunny.yaml.received")).unwrap()).unwrap();
    assert_eq!(received, origin);
}

#[tokio::test]
async fn foreground_uses_registered_launcher_and_forwards_effective_registry() {
    let d=tempdir().unwrap();let registry=d.path().join("environments.yaml");let launcher=d.path().join("stub");let entry=d.path().join("destination.yaml");
    script(&launcher,r#"#!/bin/sh
printf '%s|%s|%s' "$MRC_ENTRY_NAME" "$MRC_ENTRY_PATH" "$MRC_REGISTRY_PATH" > "$MRC_ENTRY_PATH.received"
"#);
    fs::write(&registry,serde_json::json!({"default":"wizard","environments":{"wizard":{"config":entry,"launcher":launcher}}}).to_string()).unwrap();
    let dest=mrc_entry_config::collection::Collection::read(&registry).unwrap().unwrap().get("wizard").unwrap().clone();
    let context=foreground::write_context(&serde_json::json!({"source":"independent"})).unwrap();
    let mut child=foreground::spawn_runtime("wizard",&dest,context.path()).unwrap();assert!(child.wait().await.unwrap().success());
    assert_eq!(fs::read_to_string(entry.with_extension("yaml.received")).unwrap(),format!("wizard|{}|{}",entry.display(),mrc_entry_config::collection::path().unwrap().display()));
}
#[test]
fn registry_rejects_legacy_serialization_missing_default_and_dangling_links(){
 let d=tempdir().unwrap();let registry=d.path().join("environments.yaml");
 for invalid in ["default: ordinary\nruntimes: {}\n","environments: {}\n","default: missing\nenvironments: {}\n"] {
  fs::write(&registry,invalid).unwrap();assert!(mrc_entry_config::collection::Collection::read(&registry).is_err());
 }
 fs::remove_file(&registry).unwrap();std::os::unix::fs::symlink("absent",&registry).unwrap();assert!(mrc_entry_config::collection::Collection::read(&registry).is_err());
}
