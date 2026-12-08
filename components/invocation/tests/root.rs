use protocol as error_test_wire;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Real subprocesses; these cases intentionally need no archive/socket service.
use std::process::Command;
use serde_json::Value;
fn root()->Command {let mut command=Command::new(env!("CARGO_BIN_EXE_mrc-observe"));command.env_remove("MRC_ERROR_SOCKET").arg("--");command}
#[test]fn stdout_is_preserved_and_raw_child_stderr_is_not_forwarded(){let output=root().args(["/bin/sh","-c","printf functional-product; printf child-raw-evidence >&2"]).output().unwrap();assert!(output.status.success());assert_eq!(output.stdout,b"functional-product");assert!(output.stderr.is_empty());}
#[test]fn spawn_failure_reports_native_errno_and_observation_reference(){let output=root().arg("/mrc-test-does-not-exist/executable").output().unwrap();assert_eq!(output.status.code(),Some(1));let report:Value=error_test::headers(&output.stderr).pop().unwrap();assert_eq!(report["version"],2);assert_eq!(report["facts"]["native"]["errno"],libc::ENOENT);assert_eq!(report["facts"]["started"],false);assert!(report["dependencies"][0]["observation_id"].as_str().is_some());}
#[test]fn unreported_signal_is_a_process_fact_not_invented_domain_evidence(){let output=root().args(["/bin/sh","-c","kill -TERM $$"]).output().unwrap();assert_eq!(output.status.code(),Some(128+libc::SIGTERM));let report:Value=error_test::headers(&output.stderr).pop().unwrap();assert_eq!(report["facts"]["process"]["signal"],libc::SIGTERM);assert_eq!(report["facts"]["internal_cause"],"unreported");}
