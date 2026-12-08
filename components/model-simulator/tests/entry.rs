use serde_json::Value;
use std::process::{Command, Output};

fn command(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mrc-model-simulator")).args(args).output().unwrap()
}

#[test]
fn validate_is_side_effect_free_and_bad_scenario_rejects_before_evidence_creation() {
    let directory = tempfile::tempdir().unwrap();
    let scenario = directory.path().join("scenario.json");
    std::fs::write(&scenario,include_bytes!("../scenarios/tool-round-trip.json")).unwrap();
    let output = command(&["validate","--scenario",scenario.to_str().unwrap()]);
    assert!(output.status.success());
    let record: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["event"],"scenario_valid");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(),1);
    std::fs::write(&scenario,b"{}").unwrap();
    let evidence = directory.path().join("evidence");
    let output = command(&["serve","--scenario",scenario.to_str().unwrap(),"--evidence",evidence.to_str().unwrap()]);
    assert_eq!(output.status.code(),Some(2)); assert!(output.stdout.is_empty());
    assert!(!evidence.exists());
}

#[test]
fn refuses_nonloopback_and_existing_evidence_without_overwriting_it() {
    let directory = tempfile::tempdir().unwrap(); let scenario = directory.path().join("scenario.json");
    std::fs::write(&scenario,include_bytes!("../scenarios/tool-round-trip.json")).unwrap();
    let evidence = directory.path().join("evidence");
    let args = ["serve","--scenario",scenario.to_str().unwrap(),"--evidence",evidence.to_str().unwrap()];
    let mut nonloopback = args.to_vec(); nonloopback.extend(["--listen","0.0.0.0:8089"]);
    assert_eq!(command(&nonloopback).status.code(),Some(2)); assert!(!evidence.exists());
    std::fs::write(&evidence,b"existing evidence\n").unwrap();
    let output = command(&args);
    assert_eq!(output.status.code(),Some(1)); assert!(output.stdout.is_empty());
    assert_eq!(std::fs::read(&evidence).unwrap(),b"existing evidence\n");
}
