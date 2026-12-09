use mrc_wire_provider::auth::Request;
use mrc_discovery_protocol::TraceId;
use std::{io::Write, process::{Command, Stdio}};

#[test]
fn terminal_explanation_and_reference_survive_live_projection() {
    let directory = tempfile::tempdir().unwrap();
    let request = Request::credentials(TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap(),
        "550e8400-e29b-41d4-a716-446655440000".into(),directory.path().join("store").display().to_string());
    let request = serde_json::to_string(&request).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-auth"))
        .arg("invoke").env_remove("MRC_ERROR_SOCKET")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stdout.is_empty());
    let reports: Vec<mrc_discovery_protocol::report::Report> =
        String::from_utf8(output.stderr).unwrap().lines()
            .filter_map(|line| serde_json::from_str(line).ok()).collect();
    let report = reports.iter().find(|report|
        report.disposition == mrc_discovery_protocol::report::Disposition::Terminal).unwrap();
    assert_eq!(report.code, "account_not_found");
    assert_eq!(report.message, "account not found");
    let live = mrc_reporting::projection(report);
    assert_eq!(live["message"], report.message);
    assert_eq!(live["report_id"], report.report_id);
    assert!(live.get("facts").is_none());
    assert!(live.get("causes").is_none());
}
