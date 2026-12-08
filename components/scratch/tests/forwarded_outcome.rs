//! Native wrapper exits/reports observed through the ordinary Invocation caller.
//! A local adapter fixture supplies correlated Goal-owner observations.
use std::{fs, path::PathBuf, time::Duration};
use std::os::unix::fs::PermissionsExt;
use protocol::{interfaces::invocation::Endpoint, message::{ErrorOutcome, Settlement},
    observation::ObservedReports, validation::Validate};
use serde_json::{Value, json};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("scratch-outcome-{}", mrc_reporting::fresh_id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn adapter(&self, outcome: &str, exit: i32, uncertain: bool) -> PathBuf {
        let path = self.0.join("adapter.py");
        let setup = format!("outcome={outcome:?}\nexit={exit}\nuncertain={}\nroot={:?}\n",
            if uncertain { "True" } else { "False" }, self.0.to_str().unwrap());
        fs::write(&path, format!("#!/usr/bin/python3\n{setup}{}", r#"
import json, os, sys, time, uuid
from pathlib import Path
call = json.loads(sys.stdin.readline())['call']
owner = call['request']
if outcome == 'pending':
    marker = Path(root, 'started.tmp')
    marker.write_text(str(os.getppid()))
    marker.replace(Path(root, 'started'))
    while True: time.sleep(1)
uid = lambda: str(uuid.uuid4())
terminal = dict(report_id=uid(), instance_id=uid(), component='mrc-goal-scratch',
    trace_id=owner['trace_id'], request_id=owner['request_id'],
    code='owner_' + outcome, outcome=outcome)
if uncertain: terminal['settlement'] = 'uncertain'
observation = dict(observation_id=uid(), component='mrc-runtime-gate', request_id=call['id'])
reports = dict(observation_ref=observation, report_refs=[terminal['report_id']],
    terminal_summary=terminal, reporting_state='valid', retention_state='disabled',
    observed_bytes=0, acknowledged_bytes=0)
reply = dict(protocol='mrc-runtime-gate', version=3, id=call['id'], stdout_base64='',
    observed_reports=reports, failure=None,
    process=dict(started=True, settled=True, exit_code=exit, signal=None,
        stdout_eof=True, stderr_eof=True))
Path(root, 'owner.json').write_text(json.dumps(reply))
print(json.dumps(reply))
"#)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
    fn request(&self, adapter: PathBuf) -> Value {
        json!({"protocol":"mrc-component","version":1,"trace_id":mrc_reporting::fresh_id(),
            "request_id":mrc_reporting::fresh_id(),"operation":"goal_scratch_read","input":{"id":1},
            "config":{"scratch":{"goal_id":"fixture-goal"},
                "goal_scratch_gate":{"adapter_binary":adapter,"socket_path":self.0.join("gate.sock")}}})
    }
}
impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

fn invoke(request: &Value) -> (Value, ObservedReports, Option<i32>) {
    let endpoint = Endpoint { command: env!("CARGO_BIN_EXE_mrc-goal-scratch").into(),
        args: vec!["invoke".into()], ssh: None, discovery: None, client: None };
    let mut bytes = serde_json::to_vec(request).unwrap();
    bytes.push(b'\n');
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let context = mrc_reporting::Reporter::new("scratch-outcome-test", "1").context(None, None, None);
    let captured = runtime.block_on(mrc_invocation::exchange::invoke_bounded_reported(
        &endpoint, bytes, Duration::from_secs(15), &tokio_util::sync::CancellationToken::new(),
        1_048_576, context, mrc_invocation::observation::RetentionSelection::disabled())).unwrap();
    assert!(captured.interruption.is_none(), "{:?}", captured.interruption);
    let product: Value = serde_json::from_slice(&captured.bytes).unwrap();
    assert_eq!(product["trace_id"], request["trace_id"]);
    assert_eq!(product["request_id"], request["request_id"]);
    (product, captured.observed_reports, captured.exit)
}

#[test]
fn forwarded_owner_outcomes_match_actual_exits_and_remain_traceable() {
    for (outcome, exit, uncertain) in [
        ("rejected", 2, false), ("delivery_failed", 3, false),
        ("failed", 1, false), ("cancelled", 1, false), ("limit", 1, false),
        ("failed", 1, true), ("delivery_failed", 3, true),
    ] {
        let fixture = Fixture::new();
        let request = fixture.request(fixture.adapter(outcome, exit, uncertain));
        let (product, reports, actual_exit) = invoke(&request);
        assert_eq!(actual_exit, Some(exit), "{outcome}: {product}");
        // Same correlation/exit validation used by downstream callers.
        let terminal = reports.terminal_for("mrc-goal-scratch",
            serde_json::from_value(request["trace_id"].clone()).unwrap(),
            request["request_id"].as_str(), actual_exit).unwrap().unwrap();
        assert_eq!(serde_json::to_value(terminal.outcome).unwrap(), outcome);
        assert_eq!(terminal.code, format!("owner_{outcome}"));
        assert_eq!(terminal.settlement, uncertain.then_some(Settlement::Uncertain));
        assert_eq!(product["result"]["status"], outcome);
        assert_eq!(product["result"]["result_complete"], false);
        assert_eq!(product["result"].get("settlement").is_some(), uncertain);
        let owner: Value = serde_json::from_slice(&fs::read(fixture.0.join("owner.json")).unwrap()).unwrap();
        let owner: protocol::interfaces::runtime_gate::Reply = serde_json::from_value(owner).unwrap();
        owner.validate().unwrap();
        let observed = owner.observed_reports.unwrap();
        let owner_terminal = observed.terminal_summary.as_ref().unwrap();
        assert_eq!(product["result"]["causes"], json!([owner_terminal.report_id]));
        let dependencies = product["result"]["dependencies"].as_array().unwrap();
        assert_eq!(dependencies.len(), 2);
        assert_eq!(dependencies[0], serde_json::to_value(&observed.observation_ref).unwrap());
        assert_ne!(dependencies[0]["observation_id"], dependencies[1]["observation_id"]);
    }
}

#[test]
fn correctable_model_arguments_still_exit_successfully() {
    let fixture = Fixture::new();
    let mut request = fixture.request(fixture.0.join("must-not-be-called"));
    request["input"]["id"] = json!(0);
    let (product, reports, exit) = invoke(&request);
    assert_eq!(exit, Some(0));
    assert_eq!(product["result"]["is_error"], true);
    assert!(reports.terminal_for("mrc-goal-scratch",
        serde_json::from_value(request["trace_id"].clone()).unwrap(),
        request["request_id"].as_str(), exit).unwrap().is_none());
}

#[test]
fn genuine_cancellation_preserves_uncertain_settlement() {
    let fixture = Fixture::new();
    let request = fixture.request(fixture.adapter("pending", 0, false));
    let marker = fixture.0.join("started");
    let signal = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !marker.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid: i32 = fs::read_to_string(marker).expect("owner exchange did not start").parse().unwrap();
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    });
    let (product, reports, exit) = invoke(&request);
    signal.join().unwrap();
    let terminal = reports.terminal_for("mrc-goal-scratch",
        serde_json::from_value(request["trace_id"].clone()).unwrap(),
        request["request_id"].as_str(), exit).unwrap().unwrap();
    assert_eq!(exit, Some(1));
    assert_eq!(terminal.code, "cancelled");
    // Killing the pending helper cannot certify the remote owner's settlement.
    assert_eq!(terminal.outcome, ErrorOutcome::Failed);
    assert_eq!(terminal.settlement, Some(Settlement::Uncertain));
    assert_eq!(product["result"]["settlement"], "uncertain");
    assert!(!product["result"]["dependencies"].as_array().unwrap().is_empty());
}
