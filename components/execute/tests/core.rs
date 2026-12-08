fn activity() -> protocol::correlation::TraceId { "00000000-0000-0000-0000-000000000001".parse().unwrap() }
use base64::{Engine, engine::general_purpose::STANDARD};
mod support;
use mrc_execute::{Host, contract::*, capture};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};
use tokio_util::sync::CancellationToken;

struct Location { _scratch:capture::Scratch, directory:PathBuf }
async fn allocate(_d:&tempfile::TempDir)->Location {
    let scratch=capture::Scratch::new(mrc_reporting::Reporter::new("capture-test","test").context(None,None,None)).unwrap();
    Location{directory:scratch.path().to_owned(),_scratch:scratch}
}
fn fixture(d: &tempfile::TempDir, name: &str, body: &str) -> PathBuf {
    let p = d.path().join(name);
    fs::write(&p, format!("#!/usr/bin/python3\nimport json, sys, os, time, uuid\nr=json.load(sys.stdin)\nif r['operation'] == 'describe_tools':\n print(json.dumps({{'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{{'tools':[{{'version':1,'name':'{name}','description':'fixture','parameters':{{'type':'object'}}}}]}}}}))\n sys.exit(0)\n{body}\n")).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    p
}
fn call(id: &str, name: &str) -> Call {
    Call {
        id: id.into(),
        name: name.into(),
        arguments: json!({}),
    }
}
const RESPONSE: &str = "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':r['input']}))";
async fn host(p: Vec<PathBuf>, l: &Location) -> Host {
    Host::discover(activity(),
        p,
        Duration::from_secs(5),
        Some(&l.directory), vec![],
        &CancellationToken::new(),
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn discovery_and_calls_are_sequential_correlated_and_fully_captured() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let trace = d.path().join("trace");
    let body = format!(
        "with open({:?}, 'a') as f: f.write(r['request_id'] + ' start\\n')\ntime.sleep(0.05)\nprint(json.dumps({{'protocol':'mrc-message','version':2,'record':'report','report_id':str(uuid.uuid4()),'instance_id':str(uuid.uuid4()),'component_version':'1','facts_version':1,'facts':dict(),'trace_id':r['trace_id'],'timestamp_ms':1,'component':'fixture','level':'warning','disposition':'observation','code':'dependency_warning','message':'Fixture warning','request_id':r['request_id']}}),file=sys.stderr)\n{RESPONSE}\nwith open({:?}, 'a') as f: f.write(r['request_id'] + ' end\\n')",
        trace, trace
    );
    let z = fixture(&d, "z", &body);
    let a = fixture(&d, "a", &body);
    let (mut h, discovery) = Host::discover(activity(),
        vec![z.clone(), a.clone()],
        Duration::from_secs(5),
        Some(&l.directory), vec![],
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        discovery
            .exchanges
            .iter()
            .map(|e| &e.executable)
            .collect::<Vec<_>>(),
        vec![&z, &a]
    );
    assert_eq!(
        h.descriptions()
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "z"]
    );
    assert!(
        discovery
            .exchanges
            .iter()
            .all(|e| e.process.settled && e.process.stdout_eof && e.process.stderr_eof)
    );
    let calls = vec![call("c2", "z"), call("c1", "a")];
    let b = h
        .execute(&calls, &CancellationToken::new(), None)
        .await;
    assert_eq!(b.status, "completed");
    let identities:Vec<_>=b.results.iter().map(|r|r.response.as_ref().unwrap()["request_id"].as_str().unwrap().to_owned()).collect();
    assert_ne!(identities[0],identities[1]);for id in &identities{protocol::report::uuid(id).unwrap();}
    assert_eq!(fs::read_to_string(trace).unwrap(),format!("{} start\n{} end\n{} start\n{} end\n",identities[0],identities[0],identities[1],identities[1]));
    for (i, result) in b.results.iter().enumerate() {
        assert_eq!(result.id, calls[i].id);
        assert_ne!(result.response.as_ref().unwrap()["request_id"], calls[i].id);
        assert_eq!(result.exchange.process.exit_code, Some(0));
        let e = &result.exchange;
        assert_eq!(
            e.evidence.as_ref().unwrap().directory,
            l.directory.join(format!("tool-calls/{:03}", i + 1))
        );
        assert_eq!(
            fs::read(&e.evidence.as_ref().unwrap().stdout).unwrap(),
            STANDARD.decode(&e.stdout_base64).unwrap()
        );
        assert_eq!(e.observed_reports.as_ref().unwrap().report_refs.len(),1);
        assert!(!e.evidence.as_ref().unwrap().directory.join("diagnostic.stderr").exists());
        assert_eq!(
            fs::read(&e.evidence.as_ref().unwrap().request).unwrap(),
            STANDARD.decode(&e.request_base64).unwrap()
        );
        assert!(e.evidence.as_ref().unwrap().metadata.is_file());
    }
    let duplicate = h
        .execute(
            &[call("fresh", "a"), call("c1", "a")],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(
        duplicate.failure.unwrap().code,
        "duplicate_or_empty_call_id"
    );
    assert!(duplicate.results.is_empty());
    assert_eq!(
        fs::read_dir(l.directory.join("tool-calls"))
            .unwrap()
            .count(),
        2
    );
}

#[tokio::test]
async fn batch_preflight_rejects_all_before_effects() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let mut h = host(vec![fixture(&d, "probe", RESPONSE)], &l).await;
    for calls in [
        vec![call("x", "probe"), call("y", "missing")],
        vec![Call {
            arguments: json!({"x":"x".repeat(1_048_576)}),
            ..call("x", "probe")
        }],
    ] {
        let b = h
            .execute(&calls, &CancellationToken::new(), None)
            .await;
        let failure = b.failure.unwrap();
        assert_eq!(b.status, failure.status());
        assert!(!failure.effects_uncertain);
        assert!(b.results.is_empty());
    }
    assert_eq!(
        fs::read_dir(l.directory.join("tool-calls"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn discovery_rejects_duplicates_and_retains_partial_invalid_bytes() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let p = fixture(&d, "probe", RESPONSE);
    let bad = Host::discover(activity(),
        vec![p.clone(), p],
        Duration::from_secs(5),
        Some(&l.directory), vec![],
        &CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(bad.failure.unwrap().code, "duplicate_tool_name");
    assert_eq!(bad.exchanges.len(), 2);
    let invalid = d.path().join("invalid");
    fs::write(
        &invalid,
        "#!/bin/sh\ncat >/dev/null\nprintf '{partial'; printf 'discovery diagnostic' >&2\n",
    )
    .unwrap();
    fs::set_permissions(&invalid, fs::Permissions::from_mode(0o700)).unwrap();
    let bad = Host::discover(activity(),
        vec![invalid],
        Duration::from_secs(5),
        Some(&l.directory), vec![],
        &CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(bad.failure.unwrap().code, "tool_discovery_failed");
    assert_eq!(
        STANDARD.decode(&bad.exchanges[0].stdout_base64).unwrap(),
        b"{partial"
    );
    assert_eq!(bad.exchanges[0].observed_reports.as_ref().unwrap().observed_bytes,b"discovery diagnostic".len() as u64);
    assert_eq!(bad.exchanges[0].observed_reports.as_ref().unwrap().reporting_state,protocol::observation::ReportingState::Incomplete);
}

#[tokio::test]
async fn malformed_partial_mismatched_and_nonzero_protocol_stop_without_retry() {
    for body in [
        "sys.stdout.write('{partial'); sys.stderr.write('diagnostic')",
        "print(json.dumps({'version':1,'call_id':r['request_id'],'output':{}}))",
        "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'status':'cancelled','settlement':'uncertain','error':{'code':'cancelled','message':'fixture'}}))",
        "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{},'error':{'code':'failed','message':'fixture'}}))",
        "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':'wrong','result':{}}))",
        "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{}})); sys.exit(1)",
        "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'status':'failed','error':{'code':'fixture_failed','message':'fixture'}})); sys.exit(1)",
    ] {
        let d = tempfile::tempdir().unwrap();
        let l = allocate(&d).await;
        let mut h = host(vec![fixture(&d, "probe", body)], &l).await;
        let b = h
            .execute(
                &[call("first", "probe"), call("never", "probe")],
                &CancellationToken::new(),
                None,
            )
            .await;
        assert_eq!(b.status, "failed");
        assert!(b.failure.unwrap().effects_uncertain);
        assert_eq!(b.results.len(), 1);
        let e = &b.results[0].exchange;
        assert!(e.process.settled && e.process.stdout_eof && e.process.stderr_eof);
        assert_eq!(
            fs::read(&e.evidence.as_ref().unwrap().stdout).unwrap(),
            STANDARD.decode(&e.stdout_base64).unwrap()
        );

    }
}


#[tokio::test]
async fn capture_failures_do_not_hide_successful_tool_effects() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    // A tool can interfere with its workspace. Metadata failure must remain visible,
    // while captured bytes and process status survive in the returned result.
    let body = format!(
        "os.mkdir({:?})\n{RESPONSE}",
        l.directory.join("tool-calls/001/process.json")
    );
    let mut h = host(vec![fixture(&d, "probe", &body)], &l).await;
    let b = h
        .execute(
            &[call("capture", "probe")],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(b.failure.unwrap().code, "evidence_capture_failed");
    assert_eq!(b.results[0].exchange.process.exit_code, Some(0));
    assert!(b.results[0].response.is_some());
    assert!(
        !b.results[0]
            .exchange
            .evidence
            .as_ref()
            .unwrap()
            .errors
            .is_empty()
    );
}

#[tokio::test]
async fn cancellation_retains_partial_evidence_and_awaits_group_cleanup() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let ready = d.path().join("ready");
    let p = fixture(
        &d,
        "probe",
        &format!(
            "sys.stdout.write('{{partial'); sys.stdout.flush()\nsys.stderr.write('diagnostic'); sys.stderr.flush()\nwith open({:?}, 'w') as f: f.write(str(os.getpid()))\ntime.sleep(30)",
            ready
        ),
    );
    let mut h = host(vec![p], &l).await;
    let c = CancellationToken::new();
    let cc = c.clone();
    let waiter = tokio::spawn(async move {
        for _ in 0..500 {
            if ready.exists() {
                cc.cancel();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("tool did not start");
    });
    let b = h
        .execute(
            &[call("cancel", "probe"), call("never", "probe")],
            &c,
            None,
        )
        .await;
    waiter.await.unwrap();
    assert_eq!(b.status, "failed");
    assert!(b.failure.unwrap().effects_uncertain);
    assert_eq!(b.results.len(), 1);
    let e = &b.results[0].exchange;
    assert!(e.process.settled && e.process.stdout_eof && e.process.stderr_eof);
    assert_eq!(
        fs::read(&e.evidence.as_ref().unwrap().stdout).unwrap(),
        b"{partial"
    );
    assert_eq!(e.observed_reports.as_ref().unwrap().observed_bytes,b"diagnostic".len() as u64);
    assert_eq!(e.observed_reports.as_ref().unwrap().reporting_state,protocol::observation::ReportingState::Incomplete);
    assert!(
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(e.process.pid.unwrap() as i32),
            None
        )
        .is_err()
    );
}

#[tokio::test]
async fn success_never_signals_a_reaped_group_and_pipe_eof_is_awaited() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let marker = d.path().join("descendant-finished");
    let body = format!(
        "import subprocess\nsubprocess.Popen(['/bin/sh', '-c', 'sleep 0.15; printf finished > \"$1\"', 'sh', {:?}], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\n{RESPONSE}",
        marker.to_str().unwrap()
    );
    let mut h = host(vec![fixture(&d, "probe", &body)], &l).await;
    let b = h
        .execute(
            &[call("parent", "probe")],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(b.status, "completed");
    for _ in 0..100 {
        if marker.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The old transport's unconditional post-wait killpg kills this descendant.
    assert_eq!(fs::read(marker).unwrap(), b"finished");
    let marker2 = d.path().join("drained");
    let body = format!(
        "import subprocess\nsubprocess.Popen(['/bin/sh', '-c', 'sleep 0.1; printf drained > \"$1\"', 'sh', {:?}], stdin=subprocess.DEVNULL)\n{RESPONSE}",
        marker2.to_str().unwrap()
    );
    let mut h = host(vec![fixture(&d, "pipes", &body)], &l).await;
    let b = h
        .execute(
            &[call("pipes", "pipes")],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(b.status, "completed");
    assert!(marker2.exists());
}

#[tokio::test]
async fn missing_executable_and_pre_cancelled_discovery_have_explicit_outcomes() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let missing = d.path().join("missing");
    let result = Host::discover(activity(),
        vec![missing],
        Duration::from_secs(1),
        Some(&l.directory), vec![],
        &CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(result.failure.unwrap().code, "subprocess_spawn_failed");
    assert_eq!(result.exchanges.len(), 1);
    assert!(result.exchanges[0].process.pid.is_none());
    assert!(
        result.exchanges[0]
            .evidence
            .as_ref()
            .unwrap()
            .request
            .exists()
    );
    assert!(
        result.exchanges[0]
            .evidence
            .as_ref()
            .unwrap()
            .metadata
            .exists()
    );
    let c = CancellationToken::new();
    c.cancel();
    let result = Host::discover(activity(),vec![], Duration::from_secs(1), Some(&l.directory), vec![], &c)
        .await
        .err()
        .unwrap();
    assert_eq!(result.failure.unwrap().code, "cancelled");
    assert!(result.exchanges.is_empty());
}

#[tokio::test]
async fn timeout_with_an_exited_parent_and_inherited_pipe_retains_partial_evidence() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let p = fixture(
        &d,
        "probe",
        "import subprocess\nsys.stdout.write('{partial'); sys.stdout.flush()\nsubprocess.Popen(['/bin/sleep', '30'], stdin=subprocess.DEVNULL)",
    );
    let mut h = Host::discover(activity(),
        vec![p],
        Duration::from_millis(200),
        Some(&l.directory), vec![],
        &CancellationToken::new(),
    )
    .await
    .unwrap()
    .0;
    let b = h
        .execute(
            &[call("timeout", "probe"), call("never", "probe")],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(b.failure.unwrap().code, "subprocess_timeout");
    assert_eq!(b.results.len(), 1);
    let e = &b.results[0].exchange;
    assert!(e.process.settled && e.process.stdout_eof && e.process.stderr_eof);
    assert_eq!(
        fs::read(&e.evidence.as_ref().unwrap().stdout).unwrap(),
        b"{partial"
    );
}

#[tokio::test]
async fn omitted_artifact_keeps_sequential_correlated_memory_results_without_storage() {
    let d = tempfile::tempdir().unwrap();
    let trace = d.path().join("trace");
    let body = format!(
        "with open({:?}, 'a') as f: f.write(r['request_id'] + '\\n')\n{RESPONSE}",
        trace
    );
    let tool = fixture(&d, "probe", &body);
    let (mut h, discovery) = Host::discover(activity(),
        vec![tool],
        Duration::from_secs(5),
        None, vec![],
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(discovery.exchanges[0].evidence.is_none());
    let b = h
        .execute(
            &[call("one", "probe"), call("two", "probe")],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(b.status, "completed");


    let ids:Vec<_>=b.results.iter().map(|r|r.response.as_ref().unwrap()["request_id"].as_str().unwrap().to_owned()).collect();
    assert_ne!(ids[0],ids[1]);assert_eq!(fs::read_to_string(&trace).unwrap(),format!("{}\n{}\n",ids[0],ids[1]));
    for result in &b.results {
        assert!(result.exchange.evidence.is_none());
        assert!(!result.exchange.request_base64.is_empty());
        protocol::report::uuid(result.response.as_ref().unwrap()["request_id"].as_str().unwrap()).unwrap();
        assert_ne!(result.response.as_ref().unwrap()["request_id"], result.id);
        assert!(result.exchange.process.settled);
    }
    assert_eq!(
        fs::read_dir(d.path()).unwrap().count(),
        2,
        "only tool and intentional trace"
    );
    let b = h
        .execute(
            &[call("one", "probe")],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(b.failure.unwrap().code, "duplicate_or_empty_call_id");
    assert_eq!(fs::read_to_string(trace).unwrap().lines().count(), 2);
}

#[tokio::test]
async fn capture_configuration_size_is_preflighted_before_any_batch_side_effect() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let marker = d.path().join("must-not-run");
    let p = fixture(
        &d,
        "probe",
        &format!("open({marker:?}, 'w').close()\n{RESPONSE}"),
    );
    let source=fs::read_to_string(&p).unwrap().replace("'description':'fixture'", "'capture_directory':True,'description':'fixture'");
    fs::write(&p,source).unwrap();
    let mut h = host(vec![p], &l).await;
    let mut large = call("large", "probe");
    large.arguments = json!({"value":""});
    let plain =
        json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","request_id":"00000000-0000-4000-8000-000000000001","operation":large.name,"input":large.arguments,"config":{}});
    let plain_size = serde_json::to_vec(&plain).unwrap().len();
    large.arguments["value"] = json!("x".repeat(1_048_576 - plain_size));
    // Without host recording configuration this request exactly fits the limit.
    assert_eq!(
        serde_json::to_vec(
            &json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","request_id":"00000000-0000-4000-8000-000000000001","operation":large.name,"input":large.arguments,"config":{}})
        )
        .unwrap()
        .len(),
        1_048_576
    );
    let b = h
        .execute(
            &[call("first", "probe"), large],
            &CancellationToken::new(),
            None,
        )
        .await;
    assert_eq!(b.failure.unwrap().code, "tool_request_limit");
    assert!(b.results.is_empty());
    assert!(!marker.exists());
    assert_eq!(
        fs::read_dir(l.directory.join("tool-calls"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn invalid_discovery_configuration_is_rejected_at_input() {
    let workspace = json!({"binary":"/selected/artifact", "store_root":"/store",
                           "artifact_id":"unused"});
    for (paths, timeout) in [(json!([]), 3601), (json!([""]), 1)] {
        let failure = mrc_execute::contract::Request::from_value(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"describe","input":{},"config":{"paths":paths,"timeout_seconds":timeout,"workspace":workspace}})).unwrap_err();
        assert_eq!(failure.code, "input_invalid");
    }
}

#[tokio::test]
async fn completed_last_call_survives_late_cancellation_without_required_storage_work() {
    let d = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let (mut host, _) = Host::discover(activity(),vec![fixture(&d, "probe", RESPONSE)],
        Duration::from_secs(2), None, vec![], &cancel).await.unwrap();
    let mut observe = |event| {
        if matches!(event, mrc_execute::observation::Event::ToolFinished { status: "completed", .. }) {
            cancel.cancel();
        }
    };
    let batch = host.execute(&[call("one", "probe")], &cancel, Some(&mut observe)).await;
    assert!(cancel.is_cancelled());
    assert_eq!(batch.status, "completed");
    assert!(batch.failure.is_none());
    assert_eq!(batch.results[0].status, "completed");
}

#[tokio::test]
async fn delivered_tool_outcomes_are_opaque_results_and_continue_the_batch() {
    for (status, uncertain) in [("failed", false), ("cancelled", false), ("limit", false), ("failed", true)] {
        let d = tempfile::tempdir().unwrap();
        let l = allocate(&d).await;
        let mut record = json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"1","facts_version":1,"facts":{},"disposition":"terminal","trace_id":"00000000-0000-0000-0000-000000000001","timestamp_ms":1,"component":"fixture-tool","level":"error","outcome":status,
            "code":"tool_failed","message":"fixture outcome"});
        if uncertain { record["settlement"] = json!("uncertain"); }
        let body = format!("v=json.loads({:?})\nv['request_id']=r['request_id']\nv['report_id']=str(uuid.uuid4())\nv['instance_id']=str(uuid.uuid4())\nprint(json.dumps(v),file=sys.stderr)\nprint(json.dumps({{'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{{'result_complete':False,'partial':True}}}}))\nsys.exit(1)", record.to_string());
        let mut h = host(vec![fixture(&d, "probe", &body)], &l).await;
        let b = h.execute(&[call("first", "probe"), call("never", "probe")],
            &CancellationToken::new(), None).await;
        assert_eq!(b.results.len(), 2);
        assert_eq!(b.status, "completed");
        assert!(b.failure.is_none());
        assert!(b.results.iter().all(|r| r.failure.is_none() && r.exchange.failure.is_none()));
        assert_eq!(b.results[0].exchange.process.exit_code, Some(1));
        assert_eq!(b.results[0].response.as_ref().unwrap()["result"]["partial"], true);
    }
}


#[tokio::test]
async fn tool_reply_rejects_ambiguous_keys_and_bad_frames() {
    let d = tempfile::tempdir().unwrap();
    for (name, body) in [
        ("duplicate_reply", "sys.stdout.write('{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"00000000-0000-0000-0000-000000000001\",\"status\":\"completed\",\"request_id\":\"c\",\"result\":{\"items\":[{\"marker\":1,\"marker\":2}]}}\\n')"),
        ("missing_newline", "sys.stdout.write(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{}}))"),
        ("multiline_reply", "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{}}, indent=2))"),
    ] {
        let p = fixture(&d, name, body);
        let (mut h, _) = Host::discover(activity(),vec![p], Duration::from_secs(5), None, vec![], &CancellationToken::new()).await.unwrap();
        let batch = h.execute(&[call("c", name)], &CancellationToken::new(), None).await;
        let f = batch.failure.unwrap();
        assert_eq!(f.code, "tool_response_invalid", "{name}");
        assert!(f.effects_uncertain, "{name}");
        assert!(batch.results[0].response.is_none());
    }
}

#[tokio::test]
async fn tool_warnings_are_preserved_without_failing_completion() {
    let d = tempfile::tempdir().unwrap();
    let p = fixture(&d, "warn", "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{}})); print(json.dumps({'protocol':'mrc-message','version':2,'record':'report','report_id':str(uuid.uuid4()),'instance_id':str(uuid.uuid4()),'component_version':'1','facts_version':1,'facts':dict(),'trace_id':r['trace_id'],'timestamp_ms':1,'component':'fixture-tool','level':'warning','disposition':'observation','request_id':r['request_id'],'code':'dependency_warning','message':'Partial preview'}),file=sys.stderr)");
    let (mut h, _) = Host::discover(activity(),vec![p], Duration::from_secs(5), None, vec![], &CancellationToken::new()).await.unwrap();
    let batch = h.execute(&[call("c", "warn")], &CancellationToken::new(), None).await;
    assert_eq!(batch.status, "completed");
    let summary=batch.results[0].exchange.observed_reports.as_ref().unwrap();
    assert_eq!(summary.report_refs.len(),1);assert!(summary.terminal_summary.is_none());
    assert_eq!(summary.reporting_state,protocol::observation::ReportingState::Valid);
    assert!(batch.results[0].response.as_ref().unwrap().get("warnings").is_none());
}

#[tokio::test]
async fn discovery_rejects_duplicate_parameters_and_invalid_framing() {
    let d = tempfile::tempdir().unwrap();
    for (name, reply) in [
        ("duplicate", "{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"00000000-0000-0000-0000-000000000001\",\"status\":\"completed\",\"result\":{\"tools\":[{\"version\":1,\"name\":\"tool\",\"description\":\"fixture\",\"parameters\":{\"type\":\"object\",\"type\":\"object\"}}]}}\n"),
        ("missing", "{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"00000000-0000-0000-0000-000000000001\",\"status\":\"completed\",\"result\":{\"tools\":[{\"version\":1,\"name\":\"tool\",\"description\":\"fixture\",\"parameters\":{\"type\":\"object\"}}]}}"),
    ] {
        let p = d.path().join(name);
        fs::write(&p, format!("#!/usr/bin/python3\nimport sys\nsys.stdin.read()\nsys.stdout.write({:?})\n", reply)).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        let rejected = Host::discover(activity(),vec![p], Duration::from_secs(5), None, vec![], &CancellationToken::new()).await.err().unwrap();
        assert_eq!(rejected.failure.as_ref().unwrap().code, "tool_description_invalid");
    }
}

#[tokio::test]
async fn contradictory_tool_exit_records_never_establish_cancellation_or_run_next_call() {
    for (exit, outcome) in [(2,"cancelled"),(3,"cancelled"),(2,"limit"),(1,"rejected"),(7,"failed")] {
        let d = tempfile::tempdir().unwrap();
        let record = json!({"protocol":"mrc-message","version":2,"record":"report","report_id":mrc_reporting::fresh_id(),"instance_id":mrc_reporting::fresh_id(),"component_version":"1","facts_version":1,"facts":{},"disposition":"terminal","trace_id":"00000000-0000-0000-0000-000000000001","timestamp_ms":1,"component":"fixture-tool","level":"error",
            "outcome":outcome,"code":"tool_failed","message":"fixture outcome"});
        let body = format!("v=json.loads({:?})\nv['request_id']=r['request_id']\nv['report_id']=str(uuid.uuid4())\nv['instance_id']=str(uuid.uuid4())\nprint(json.dumps(v),file=sys.stderr)\nprint(json.dumps({{'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{{'result_complete':False,'partial':True}}}}))\nsys.exit({exit})", record.to_string());
        let cancel = CancellationToken::new();
        let (mut h, _) = Host::discover(activity(),vec![fixture(&d,"probe",&body)], Duration::from_secs(5),None, vec![],&cancel).await.unwrap();
        let batch = h.execute(&[call("first","probe"),call("never","probe")],&cancel,None).await;
        assert_eq!(batch.results.len(),1);
        assert_eq!(batch.status,"failed");
        let failure = batch.failure.unwrap();
        assert_eq!(failure.code,"tool_response_invalid", "{exit}/{outcome}");
        assert!(failure.effects_uncertain);
        assert_eq!(batch.results[0].response.as_ref().unwrap()["result"]["partial"],true);
        assert_eq!(batch.results[0].exchange.process.exit_code,Some(exit));
    }
}


#[tokio::test]
async fn trace_mismatch_in_tool_product_or_error_cannot_establish_cancellation() {
    let d=tempfile::tempdir().unwrap();
    for (name, body) in [
        ("wrong_product", "print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':'00000000-0000-0000-0000-000000000002','request_id':r['request_id'],'result':{}}))"),
        ("wrong_error", "print(json.dumps({'protocol':'mrc-message','version':2,'record':'report','report_id':str(uuid.uuid4()),'instance_id':str(uuid.uuid4()),'component_version':'1','facts_version':1,'facts':dict(),'trace_id':'00000000-0000-0000-0000-000000000002','timestamp_ms':1,'component':'fixture','level':'error','disposition':'terminal','code':'cancelled','message':'cancelled','request_id':r['request_id'],'outcome':'cancelled'}),file=sys.stderr);sys.exit(1)"),
    ] {
        let path=fixture(&d,name,body);
        let (mut host, discovery)=Host::discover(activity(),vec![path],Duration::from_secs(5),None, vec![],&CancellationToken::new()).await.unwrap();
        let raw=STANDARD.decode(&discovery.exchanges[0].stdout_base64).unwrap();
        let request:serde_json::Value=serde_json::from_slice(&raw).unwrap();
        assert_eq!(request["trace_id"],activity().to_string());
        let batch=host.execute(&[call("call",name)],&CancellationToken::new(),None).await;
        assert_eq!(batch.status,"failed");
        assert!(batch.failure.as_ref().unwrap().effects_uncertain);
        assert!(batch.results[0].response.is_none());
    }
}


#[tokio::test]
async fn public_tool_calls_carry_opaque_input_and_stable_request_identity() {
    use tokio::io::AsyncBufReadExt;
    let d=tempfile::tempdir().unwrap();
    let tool=fixture(&d,"observed",RESPONSE);
    let socket=d.path().join("monitor.sock");
    let listener=tokio::net::UnixListener::bind(&socket).unwrap();
    let target=protocol::output::Target {producer_sockets:Default::default(), id:"monitor".into(),socket_path:socket.to_str().unwrap().into(),select:protocol::output::Selection{
        kinds:vec![protocol::output::Kind::Data],components:vec!["mrc-execute".into()],surfaces:vec!["tool.call".into()],fields:vec![],
    }};
    let cancel=CancellationToken::new();
    let (mut host,_)=Host::discover(activity(),vec![tool],Duration::from_secs(5),None,vec![target],&cancel).await.unwrap();
    let input=json!({"command":"opaque input, not a shell inference","number":42});
    let batch=host.execute(&[Call{id:"call-public".into(),name:"observed".into(),arguments:input.clone()}],&cancel,None).await;
    assert!(batch.failure.is_none());
    let (stream,_)=tokio::time::timeout(Duration::from_secs(5),listener.accept()).await.unwrap().unwrap();
    let mut lines=tokio::io::BufReader::new(stream).lines();
    let mut events=vec![];
    while let Some(line)=tokio::time::timeout(Duration::from_secs(5),lines.next_line()).await.unwrap().unwrap() {
        let record:serde_json::Value=serde_json::from_str(&line).unwrap();
        assert_eq!(record["trace_id"],activity().to_string());assert_eq!(record["surface"],"tool.call");
        assert_eq!(record["values"][""]["request_id"],"call-public");
        events.push(record["values"][""].clone());
    }
    assert_eq!(events.len(),2);assert_eq!(events[0]["event"],"dispatched");
    assert_eq!(events[0]["arguments"],input);assert_eq!(events[1]["event"],"completed");
    assert_eq!(events[1]["process_settled"],true);
}

#[tokio::test]
async fn large_fresh_result_is_complete_and_retained_response_remains_retrievable() {
    let d = tempfile::tempdir().unwrap();
    let l = allocate(&d).await;
    let mut h = host(vec![fixture(&d, "large", RESPONSE)], &l).await;
    let mut c = call("large-result", "large");
    c.arguments = json!({"content":"界".repeat(6000), "next_offset":81,
        "complete":false, "optional":null});
    let b = h.execute(&[c.clone()], &CancellationToken::new(), None).await;
    assert!(b.failure.is_none());
    let delivery = b.results[0].delivery.as_ref().unwrap();
    assert_eq!(delivery["output"], c.arguments);
    assert!(delivery["reference"].is_null());
    let retained = &b.results[0].exchange.evidence.as_ref().unwrap().stdout;
    let response: serde_json::Value = serde_json::from_slice(&fs::read(retained).unwrap()).unwrap();
    assert_eq!(response["result"], c.arguments);
}
