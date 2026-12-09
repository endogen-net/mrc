//! The generic return helper does not need any running MRC services.
#![cfg(unix)]
use mrc_cli::foreground::{Reopen,Transfer};
use mrc_entry_config::collection::Destination;
use std::{fs,os::unix::fs::PermissionsExt,process::Command};

#[test]
fn failed_visit_reopens_exact_source_and_consumes_plan() {
    let dir=tempfile::tempdir().unwrap();let root=dir.path();
    let source=root.join("source client");
    fs::write(&source,"#!/bin/sh\nprintf '%s\\n' \"$MRC_ENTRY_NAME|$MRC_ENTRY_PATH|$1|$2\"\n").unwrap();
    fs::set_permissions(&source,fs::Permissions::from_mode(0o700)).unwrap();
    let plan=Transfer{registry:root.join("environments.yaml"),name:"other".into(),
        destination:Destination{entry:root.join("other.yaml"),launcher:root.join("absent launcher")},
        reopen:Reopen{binary:source,entry:root.join("source entry.yaml"),name:Some("source".into()),
            args:vec!["--resume-goal-id".into(),"stable-id".into()]},handoff:Some(serde_json::json!({"source":"opaque"}))};
    let path=root.join("plan.json");fs::write(&path,serde_json::to_vec(&plan).unwrap()).unwrap();
    fs::set_permissions(&path,fs::Permissions::from_mode(0o600)).unwrap();
    let output=Command::new(env!("CARGO_BIN_EXE_mrc-switch")).arg(&path).output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    assert!(!path.exists());
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("source|{}|--resume-goal-id|stable-id",root.join("source entry.yaml").display())));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Could not visit other"));
}

fn script(path:&std::path::Path,text:&str) {
    fs::write(path,text).unwrap();
    fs::set_permissions(path,fs::Permissions::from_mode(0o700)).unwrap();
}
fn transfer(root:&std::path::Path,source:std::path::PathBuf)->Transfer {
    Transfer{registry:root.join("environments.yaml"),name:"other".into(),
        destination:Destination{entry:root.join("other.yaml"),launcher:root.join("destination")},
        reopen:Reopen{binary:source,entry:root.join("source entry.yaml"),name:Some("source".into()),
            args:vec!["--resume-goal-id".into(),"stable-id".into()]},handoff:Some(serde_json::json!({"source":"opaque"}))}
}
fn run_plan(root:&std::path::Path,plan:&Transfer)->std::process::Output {
    let path=root.join("plan.json");fs::write(&path,serde_json::to_vec(plan).unwrap()).unwrap();
    fs::set_permissions(&path,fs::Permissions::from_mode(0o600)).unwrap();
    let output=Command::new(env!("CARGO_BIN_EXE_mrc-switch")).arg(&path).output().unwrap();
    assert!(!path.exists());output
}

#[test]
fn visit_returns_through_atomic_replacement_at_exact_source_path() {
    let dir=tempfile::tempdir().unwrap();let root=dir.path();let source=root.join("source client");
    script(&source,"#!/bin/sh\nexit 89\n");
    let plan=transfer(root,source.clone());plan.reopen.validate().unwrap();
    script(&root.join("replacement"),"#!/bin/sh\nprintf 'updated-source|%s|%s|%s|%s\\n' \"$MRC_ENTRY_NAME\" \"$MRC_ENTRY_PATH\" \"$1\" \"$2\"\n");
    script(&root.join("destination"),"#!/bin/sh\nroot=${0%/*}\nprintf 'visit\\n' >> \"$root/visits\"\nmv \"$root/replacement\" \"$root/source client\"\n");
    let output=run_plan(root,&plan);assert!(output.status.success(),"{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("updated-source|source|{}|--resume-goal-id|stable-id",root.join("source entry.yaml").display())));
    assert_eq!(fs::read_to_string(root.join("visits")).unwrap(),"visit\n");
}

#[test]
fn source_removed_during_visit_reports_exact_path_and_does_not_retry() {
    let dir=tempfile::tempdir().unwrap();let root=dir.path();let source=root.join("source client");
    script(&source,"#!/bin/sh\nexit 0\n");
    let plan=transfer(root,source.clone());plan.reopen.validate().unwrap();
    script(&root.join("destination"),"#!/bin/sh\nroot=${0%/*}\nprintf 'visit\\n' >> \"$root/visits\"\nrm \"$root/source client\"\n");
    let output=run_plan(root,&plan);assert_eq!(output.status.code(),Some(1));
    let stderr=String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not reopen source attachment"),"{stderr}");
    assert!(stderr.contains(&format!("{source:?}")),"{stderr}");
    assert!(stderr.contains("os error 2"),"{stderr}");
    assert_eq!(fs::read_to_string(root.join("visits")).unwrap(),"visit\n");
}

#[test]
fn literal_deleted_suffix_is_a_valid_source_path_not_rewritten() {
    let dir=tempfile::tempdir().unwrap();let root=dir.path();
    let source=root.join("source client (deleted)");
    script(&source,"#!/bin/sh\nprintf 'literal-source\\n'\n");
    script(&root.join("destination"),"#!/bin/sh\nexit 0\n");
    let plan=transfer(root,source);plan.reopen.validate().unwrap();
    let output=run_plan(root,&plan);assert!(output.status.success(),"{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("literal-source"));
}
