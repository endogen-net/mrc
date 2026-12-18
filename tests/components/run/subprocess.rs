//! Synthetic model endpoint + real Execute/exec/artifact processes. Not live inference.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const RUN: &str = env!("CARGO_BIN_EXE_mrc-run");
mod support;
fn root() -> PathBuf { support::root().to_owned() }
const PROVIDER: &str = r#"
import base64,json,sys,os,shlex
line=sys.stdin.buffer.readline()
assert line.endswith(b'\n')
r=json.loads(line)
assert set(r)=={'protocol','version','trace_id','operation','input','config','request_id'}
assert r['protocol']=='mrc-component' and r['version']==1 and r['operation']=='turn'
assert set(r['input'])=={'context','tools','origin'}
assert set(r['config'])=={'credentials','settings','compact_threshold','request_timeout_seconds'}
assert r['config']['credentials']['access_token']=='fixture-secret-credentials'
assert r['config']['settings']['model']=='fixture-model'
assert r['config']['request_timeout_seconds']==0
assert r['config']['compact_threshold']==100000
h=r['input']['context']; mode=sys.argv[1]
artifact_off=mode in ('off','bytes_off')
byte_case=mode in ('bytes','bytes_off')
def check_stream(stream, expected, limit):
 try:
  text=expected[:limit].decode('utf-8')
 except UnicodeDecodeError:
  assert stream['excerpt']['encoding']=='base64'
  assert base64.b64decode(stream['excerpt']['data'],validate=True)==expected[:limit]
 else:
  assert stream['excerpt']['encoding']=='utf-8' and stream['excerpt']['data']==text
 assert stream['excerpt']['truncated']==(len(expected)>limit)
 assert stream['bytes_observed']==len(expected)
 assert stream['eof']==True and stream['read_error'] is None
 if artifact_off: assert stream['retained'] is None
 else: assert 'retained' not in stream
with open(sys.argv[2], 'a') as f: f.write(json.dumps(r)+'\n')
pass # No arbitrary diagnostics on the machine error stream.
results=[e for e in h if e['type']=='tool_result']
if results:artifact_off=all(e['output']['reference'] is None for e in results)
if mode=='failure':
 print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],timestamp_ms=1,component='mrc-turn',request_id=r['request_id'],level='error',outcome='failed',code='provider_response_failed',message='Fixture failure')),file=sys.stderr);sys.exit(1)
if mode=='malformed': print('{broken');sys.exit(0)
if mode=='plain' or results:
 if results:
  assert [e['id'] for e in results]==['one','two']
  if mode in ('partial_failure','tool_failure'):
   first=results[0]['output']['output']
   assert first['result_complete'] is False
   assert first['error']['code']==('timeout' if mode=='partial_failure' else 'invalid_arguments')
   assert first['operation_status']==('limit' if mode=='partial_failure' else 'failed')
   assert results[1]['output']['output']['command_success'] is True
  else:
   expected_streams=[(b'\x00\xffABCD',b'\xfeerr'),(b'second',b'\x00\xff')] if byte_case else [(b'first',b''),(b'second',b'')]
   for i,(e,(stdout,stderr)) in enumerate(zip(results,expected_streams)):
    output=e['output']['output']
    check_stream(output['stdout'],stdout,4 if byte_case else 4096)
    check_stream(output['stderr'],stderr,4 if byte_case else 4096)
    assert output['process_settled']==True and output['signal'] is None
    assert output['exit_code']==(7 if byte_case and i==1 else 0)
    assert output['command_success']==(not byte_case or i==0)
  if artifact_off: assert all(e['output']['reference'] is None for e in results)
  else: assert all(e['output']['reference']['retrieve_response']['artifact_id'] for e in results)
  replay=[e for e in h if e['type']=='continuation'][0]['continuation']
  assert replay['output'][0]['encrypted_content']=='opaque-fixture-reasoning'
  assert replay['output'][0]['summary']==[{'type':'summary_text','text':'unchanged'}]
  assert len(replay['output'])==3
 text='done';calls=[]
 output=[dict(type='message',id='msg',status='completed',role='assistant',content=[dict(type='output_text',text=text,annotations=[])])]
else:
 files=os.path.dirname(sys.argv[2])
 commands=['printf first; printf retained > evidence.txt', 'test -f evidence.txt && printf second']
 if mode=='long_label': commands[0]+=' # retained-full-request-'+('界🦀'*200)
 if mode=='interruption': commands=['printf started > '+shlex.quote(sys.argv[2]+'.started')+'; sleep 30','printf SHOULD_NOT_RUN']
 if mode=='tool_failure': commands=['printf first','printf second']
 if byte_case: commands=[r"printf '\000\377ABCD'; printf '\376err' >&2",r"printf second; printf '\000\377' >&2; exit 7"]
 if mode=='partial_failure': commands=[r"printf '\000\377partial'; printf '\376err' >&2; sleep 30",'printf SHOULD_NOT_RUN > '+shlex.quote(sys.argv[2]+'.later')]
 calls=[dict(id=id,name='exec',arguments=dict(command=cmd,cwd=files,timeout_seconds=1 if mode=='partial_failure' else 40,max_output_bytes=4 if byte_case or mode=='partial_failure' else 4096)) for id,cmd in zip(['one','two'],commands)]
 if mode=='tool_failure': calls[0]['arguments']['cwd']='/definitely/missing/mrc-run-fixture'
 if mode=='invalid_arguments': calls[0]['arguments']=[]
 if mode=='duplicate': calls[1]['id']='one'
 if mode=='unknown': calls[1]['name']='not_registered'
 text=''
 output=[dict(type='reasoning',id='reason',summary=[dict(type='summary_text',text='unchanged')],encrypted_content='opaque-fixture-reasoning')]+[dict(type='function_call',id='wire-'+c['id'],call_id=c['id'],namespace='mrc',name=c['name'],arguments=json.dumps(c['arguments']),status='completed') for c in calls]
continuation=dict(version=1,provider='openai_responses',output=output)
if mode=='opaque': continuation.update(version=9,provider='fixture_provider',extension={'reasoning':{'encrypted':'unchanged'},'unknown':[1,{'x':True}]})
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation=continuation,usage={'input_tokens':1})))))
"#;
struct Fixture {
    dir: TempDir,
    input: Value,
}
impl Fixture {
    fn new(mode: &str, tools: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let provider = dir.path().join("turn.py");
        fs::write(&provider, PROVIDER).unwrap();
        let input = json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run","input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},"config":{"include_evidence":true,"credentials":{"type":"snapshot","access_token":"fixture-secret-credentials","expires_at":9999999999u64},"settings":{"model":"fixture-model","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
   "turn_endpoint":{"command":"python3","args":[provider,mode,dir.path().join("requests")]},"execute_endpoint":{"command":support::binary("execute/target/debug/mrc-execute"),"args":["invoke"]},
   "tool_binaries":if tools { vec![support::binary("tools/exec/target/debug/mrc-tool-exec"),support::binary("artifact/target/debug/mrc-artifact")] } else { vec![] },
   "artifact":{"binary":support::binary("artifact/target/debug/mrc-artifact"),"store_root":dir.path().join("store"),"preview":{"exclude_paths":["discovery","tool-calls"]}},"max_turns":3}});
        Self { dir, input }
    }
    fn spawn(&self) -> std::process::Child {
        let mut c = Command::new(RUN);
        c.arg("invoke");
        let mut c = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin
            .take()
            .unwrap()
            .write_all(format!("{}\n", self.input).as_bytes())
            .unwrap();
        c
    }
    fn run(&self) -> (Output, Value) {
        let out = self.spawn().wait_with_output().unwrap();
        let v = channels(&out);
        (out, v)
    }
}
// Keep the two authoritative channels visibly separate in assertions.
fn channels(out:&Output)->Value {
    let product=if out.stdout.is_empty(){Value::Null}else{serde_json::from_slice::<Value>(&out.stdout).unwrap()};
    let records=String::from_utf8_lossy(&out.stderr).lines().map(|l|serde_json::from_str::<Value>(l).unwrap()).collect::<Vec<_>>();
    let error=records.iter().rev().find(|r|r["disposition"]=="terminal").cloned().unwrap_or(Value::Null);
    json!({"product":product,"record":error,"records":records})
}
// These are local binary-composition checks, not coordinator filesystem logic.
// Assert observations and raw evidence separately: a bounded excerpt is never
// proof that all bytes were retained or that the command succeeded.
fn call_artifact(v:&Value)->&Value {
    v["product"]["result"]["evidence"]["artifacts"].as_array().unwrap().iter()
        .find(|a|a["calls"].as_array().is_some_and(|c|!c.is_empty())).unwrap()
}
fn assert_stream(stream: &Value, encoded: &str, bytes: &[u8], truncated: bool, recording: bool) {
    let prefix = if truncated { &bytes[..4] } else { bytes };
    let encoding = if std::str::from_utf8(prefix).is_ok() { "utf-8" } else { "base64" };
    assert_eq!(
        stream["excerpt"],
        json!({"encoding":encoding,"data":encoded,"truncated":truncated})
    );
    assert_eq!(stream["bytes_observed"], bytes.len());
    assert_eq!(stream["eof"], true);
    assert!(stream["read_error"].is_null());
    if recording {
        let retained = &stream["retained"];
        assert_eq!(retained["encoding"], "raw");
        assert_eq!(retained["bytes_written"], bytes.len());
        assert_eq!(retained["complete"], true);
        assert!(retained["write_error"].is_null());
        // Tool-owned path is temporary; durable bytes are checked through the reference.
    } else {
        assert!(stream["retained"].is_null());
    }
}

#[test]
fn binary_excerpts_and_nonzero_command_exit_round_trip_with_artifacts_on_and_off() {
    for recording in [true, false] {
        let mut f = Fixture::new(if recording { "bytes" } else { "bytes_off" }, true);
        if !recording {
            f.input["config"]
                .as_object_mut()
                .unwrap()
                .remove("artifact");
        }
        let (o, v) = f.run();
        assert!(o.status.success(), "{v}");
        assert_eq!(v["product"]["result"]["result_complete"], true);
        assert_eq!(v["product"]["result"]["tool_calls_completed"], 2);
        assert_eq!(v["product"]["result"]["turns"], 2);
        assert_eq!(v["record"]["settlement"].as_str().is_some(), false);
        let results: Vec<_> = v["product"]["result"]["evidence"]["history"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "tool_result")
            .collect();
        assert_eq!(results.len(), 2);
        for (i, (stdout, stderr, encoded_stdout, encoded_stderr)) in [
            (
                b"\x00\xffABCD".as_slice(),
                b"\xfeerr".as_slice(),
                "AP9BQg==",
                "/mVycg==",
            ),
            (
                b"second".as_slice(),
                b"\x00\xff".as_slice(),
                "seco",
                "AP8=",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let e = results[i];
            assert_eq!(e["id"], if i == 0 { "one" } else { "two" });
            let output = &e["output"]["output"];
            assert_stream(&output["stdout"], encoded_stdout, stdout, true, recording);
            assert_stream(&output["stderr"], encoded_stderr, stderr, false, recording);
            assert_eq!(output["process_settled"], true);
            assert!(output["signal"].is_null());
            assert_eq!(output["exit_code"], if i == 0 { 0 } else { 7 });
            assert_eq!(output["command_success"], i == 0);
            if recording {
                let response: Value = serde_json::from_slice(
                    &fs::read(
                        e["output"]["reference"]["exchange"]["stdout"]
                            .as_str()
                            .unwrap(),
                    )
                    .unwrap(),
                )
                .unwrap();
                assert!(response.get("status").is_none());
                let request:Value=serde_json::from_slice(&fs::read(e["output"]["reference"]["exchange"]["request"].as_str().unwrap()).unwrap()).unwrap();
                assert_eq!(response["request_id"],request["request_id"]);assert_ne!(response["request_id"],e["id"]);assert!(protocol::TraceId::parse(response["request_id"].as_str().unwrap()).is_ok());
                assert_eq!(response["result"], *output);
            } else {
                assert!(e["output"]["reference"].is_null());
            }
        }
        if !recording {
            assert_eq!(v["product"]["result"]["evidence"]["artifacts"], json!([]));
            assert!(!f.dir.path().join("store").exists());
            // No hidden tool recording alongside the artifact-off cwd.
            let mut files: Vec<_> = fs::read_dir(f.dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            files.sort();
            assert_eq!(files, ["requests", "turn.py"]);
        }
    }
}

#[test]
fn tool_timeout_is_delivered_to_next_model_turn_with_partial_byte_evidence() {
    let f = Fixture::new("partial_failure", true);
    let (o, v) = f.run();
    assert!(o.status.success(), "{v}");
    assert!(v["record"].is_null());
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 2);
    assert_eq!(v["product"]["result"]["turns"], 2);
    let results: Vec<_> = v["product"]["result"]["evidence"]["history"].as_array().unwrap()
        .iter().filter(|e| e["type"] == "tool_result").collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["output"]["output"]["error"]["code"], "timeout");
    let calls = call_artifact(&v)["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(v["product"]["result"]["evidence"]["artifacts"].as_array().unwrap().len(), 2);
    assert_eq!(calls[0]["id"], "one");
    assert_eq!(calls[0]["status"], "completed");
    let response: Value = serde_json::from_slice(
        &fs::read(calls[0]["delivery"]["reference"]["exchange"]["stdout"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    assert!(protocol::TraceId::parse(response["request_id"].as_str().unwrap()).is_ok());
    assert_eq!(response["result"]["result_complete"], false);
    assert!(calls[0]["delivery"]["reference"]["exchange"].get("stderr").is_none());
    let metadata:Value=serde_json::from_slice(&fs::read(calls[0]["delivery"]["reference"]["exchange"]["metadata"].as_str().unwrap()).unwrap()).unwrap();
    assert!(metadata["observed_reports"]["report_refs"].as_array().is_some_and(|r|!r.is_empty()),"{metadata}");

    assert_eq!(response["result"]["process_settled"], true);
    assert_stream(
        &response["result"]["stdout"],
        "AP9wYQ==",
        b"\x00\xffpartial",
        true,
        true,
    );
    assert_stream(
        &response["result"]["stderr"],
        "/mVycg==",
        b"\xfeerr",
        false,
        true,
    );
    // The run can complete while the tool operation did not.
    assert_ne!(response["result"]["command_success"], true);
    assert!(f.dir.path().join("requests.later").exists());
    assert_eq!(
        fs::read_to_string(f.dir.path().join("requests"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn direct_answer_uses_required_result_only() {
    let mut f = Fixture::new("plain", false);
    f.input["config"]["execute_endpoint"]["command"] = json!("/not-launched-execute");
    let (o, v) = f.run();
    assert!(o.status.success());
    assert_eq!(v["product"]["result"]["texts"], json!(["done"]));
    assert_eq!(v["product"]["result"]["turns"], 1);
    assert_eq!(v["product"]["result"]["evidence"]["history"].as_array().unwrap().len(), 2);
    assert_eq!(v["product"]["result"]["evidence"]["artifacts"].as_array().unwrap().len(), 0);
    assert!(o.stderr.is_empty());
}
#[test]
fn provider_address_is_forwarded_unchanged_and_omitted_by_default() {
    for url in [None, Some("http://127.0.0.1:8089/v1/responses"), Some("https://provider.example/custom/responses?deployment=test")] {
        let mut f = Fixture::new("plain", false);
        if let Some(url) = url {
            f.input["config"]["response_url"] = json!(url);
            // The fixture continues to require the exact admitted Turn config.
            fs::write(f.dir.path().join("turn.py"), PROVIDER.replace(
                "{'credentials','settings','compact_threshold','request_timeout_seconds'}",
                "{'credentials','settings','compact_threshold','request_timeout_seconds','response_url'}",
            )).unwrap();
        }
        let (out, value) = f.run();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(value["product"]["result"]["texts"], json!(["done"]));
        let requests = fs::read_to_string(f.dir.path().join("requests")).unwrap();
        let request: Value = serde_json::from_str(requests.trim()).unwrap();
        assert_eq!(request["config"].get("response_url"), url.map(|url|json!(url)).as_ref());
    }
}

#[test]
fn sequential_tool_round_trip_replay_and_retained_references() {
    let f = Fixture::new("round", true);
    let (o, v) = f.run();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 2);
    assert_eq!(v["product"]["result"]["turns"], 2);
    let artifacts = v["product"]["result"]["evidence"]["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 2);
    let artifacts:Vec<_>=artifacts.iter().filter(|a|!a["calls"].as_array().unwrap().is_empty()).collect();
    assert_eq!(artifacts[0]["calls"][0]["id"], "one");
    assert_eq!(artifacts[1]["calls"][0]["id"], "two");
    let reference=&artifacts[1]["calls"][0]["delivery"]["reference"];
    assert!(!reference["index_hints"]["entries"].as_array().unwrap().is_empty());
    assert_eq!(fs::read_to_string(f.dir.path().join("evidence.txt")).unwrap(),"retained");
    let h = v["product"]["result"]["evidence"]["history"].as_array().unwrap();
    let results: Vec<_> = h.iter().filter(|e| e["type"] == "tool_result").collect();
    for (e, (bytes, encoded)) in results.into_iter().zip([
        (b"first".as_slice(), "first"),
        (b"second".as_slice(), "second"),
    ]) {
        assert_stream(
            &e["output"]["output"]["stdout"],
            encoded,
            bytes,
            false,
            true,
        );
        assert_stream(&e["output"]["output"]["stderr"], "", b"", false, true);
        let r = &e["output"]["reference"];
        assert!(PathBuf::from(r["exchange"]["request"].as_str().unwrap()).is_file());
        assert!(PathBuf::from(r["exchange"]["stdout"].as_str().unwrap()).is_file());
        let retained: Value =
            serde_json::from_slice(&fs::read(r["exchange"]["request"].as_str().unwrap()).unwrap())
                .unwrap();
        assert_ne!(retained["request_id"],e["id"]);assert!(protocol::TraceId::parse(retained["request_id"].as_str().unwrap()).is_ok());
        let record = artifacts.iter().flat_map(|a|a["calls"].as_array().unwrap()).into_iter()
            .find(|c| c["id"] == e["id"])
            .unwrap();
        assert_eq!(record["delivery"], e["output"]);
    }
    let request_hint = reference["index_hints"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| {
            e["path"]
                .as_str()
                .is_some_and(|p| p.starts_with("tool-calls/") && p.ends_with("request.json"))
        })
        .unwrap();
    assert_eq!(request_hint["preview"]["kind"], "excluded");
    let requests = fs::read_to_string(f.dir.path().join("requests")).unwrap();
    assert_eq!(requests.lines().count(), 2);
}
#[test]
fn execute_delivery_keeps_full_requests_results_and_supplied_exchange_previews() {
    let mut f = Fixture::new("long_label", true);
    // Explicitly enable previews. Run must not synthesize them when omitted/excluded.
    f.input["config"]["artifact"]["preview"] = json!({});
    let (o, v) = f.run();
    assert!(o.status.success(), "{v}");
    let results: Vec<_> = v["product"]["result"]["evidence"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "tool_result")
        .collect();
    let r = &results[0]["output"]["reference"];
    let record = &call_artifact(&v)["calls"][0];
    assert_eq!(record["delivery"], results[0]["output"]);
    let request: Value =
        serde_json::from_slice(&fs::read(r["exchange"]["request"].as_str().unwrap()).unwrap())
            .unwrap();
    let replay = v["product"]["result"]["evidence"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "continuation")
        .unwrap();
    let source: Value = serde_json::from_str(
        replay["continuation"]["output"][1]["arguments"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(request["input"], source);
    assert!(
        request["input"]["command"]
            .as_str()
            .unwrap()
            .ends_with(&"界🦀".repeat(200))
    );
    let response: Value =
        serde_json::from_slice(&fs::read(r["exchange"]["stdout"].as_str().unwrap()).unwrap())
            .unwrap();
    assert_eq!(response["result"], results[0]["output"]["output"]);
    let entries = r["index_hints"]["entries"].as_array().unwrap();
    for suffix in ["request.json", "protocol.stdout"] {
        let entry = entries
            .iter()
            .find(|e| {
                e["path"]
                    .as_str()
                    .is_some_and(|p| p.starts_with("tool-calls/") && p.ends_with(suffix))
            })
            .unwrap();
        assert_eq!(entry["preview"]["kind"], "text_prefix");
        assert!(!entry["preview"]["text"].as_str().unwrap().is_empty());
        assert!(entry["preview"]["truncated"].is_boolean());
    }
    let logged = fs::read_to_string(f.dir.path().join("requests")).unwrap();
    let first:Value=serde_json::from_str(logged.lines().next().unwrap()).unwrap();
    assert!(first["input"]["context"].as_array().unwrap().iter().all(|e|e["message"]["role"]!="developer"));
}

#[test]
fn omitted_preview_keeps_exchange_hints_metadata_only() {
    let mut f = Fixture::new("round", true);
    f.input["config"]["artifact"]
        .as_object_mut()
        .unwrap()
        .remove("preview");
    let (o, v) = f.run();
    assert!(o.status.success(), "{v}");
    let entries = call_artifact(&v)["calls"][0]["delivery"]["reference"]["index_hints"]["entries"]
        .as_array()
        .unwrap();
    assert!(entries.iter().any(|e| {
        e["path"]
            .as_str()
            .is_some_and(|p| p.starts_with("tool-calls/") && p.ends_with("request.json"))
    }));
    assert!(entries.iter().all(|e| e.get("preview").is_none()));
}

#[test]
fn failures_preflight_and_limits_do_not_run_later_calls() {
    for mode in [
        "failure",
        "malformed",
        "duplicate",
        "unknown",
    ] {
        let f = Fixture::new(mode, mode != "failure" && mode != "malformed");
        let (o, v) = f.run();
        assert_eq!(o.status.code(), Some(1), "{mode}");
        assert_eq!(v["record"]["outcome"], "failed");
        assert_eq!(v["product"]["result"]["tool_calls_completed"], 0);
        assert!(!String::from_utf8_lossy(&o.stdout).contains("fixture-secret"));
        assert!(!String::from_utf8_lossy(&o.stderr).contains("fixture-secret"));
        if mode == "unknown" || mode == "duplicate" {
            assert!(
                v["product"]["result"]["evidence"]["artifacts"].as_array().unwrap().is_empty()
            );
        }

    }
    for (key, n) in [("max_turns", 1), ("max_tool_calls", 1)] {
        let mut f = Fixture::new("round", true);
        f.input["config"][key] = json!(n);
        let (o, v) = f.run();
        assert_eq!(o.status.code(), Some(0));
        assert!(v["records"].as_array().unwrap().iter().all(|r|r["disposition"]=="observation"));
        assert_eq!(v["product"]["result"]["result_complete"], false);
        assert_eq!(v["product"]["result"]["tool_calls_completed"], 0);
        assert!(
            v["product"]["result"]["evidence"]["artifacts"].as_array().unwrap().is_empty()
        );
    }
}
#[test]
fn settled_shell_interruption_preserves_uncertain_effects_and_never_retries() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    let f = Fixture::new("interruption", true);
    let child = f.spawn();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let started = f.dir.path().join("requests.started").is_file();
        if started {
            break;
        }
        assert!(Instant::now() < deadline, "tool did not start");
        thread::sleep(Duration::from_millis(10));
    }
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let o = child.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(1));
    let v: Value = channels(&o);
    assert_eq!(v["record"]["settlement"].as_str().is_some(), true);
    assert_eq!(v["record"]["facts"]["cancel_work_stopped"], true);
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 0);
    assert_eq!(
        fs::read_to_string(f.dir.path().join("requests"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}
#[test]
fn actual_turn_executable_failure_is_sanitized() {
    let mut f = Fixture::new("plain", false);
    f.input["config"]["credentials"]["expires_at"] = json!(1);
    f.input["config"]["turn_endpoint"] =
        json!({"command":support::binary("turn/target/debug/mrc-turn"),"args":["invoke"]});
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(v["record"]["code"], "turn_failed");
    assert!(!String::from_utf8_lossy(&o.stdout).contains("fixture-secret"));
    assert!(!String::from_utf8_lossy(&o.stderr).contains("fixture-secret"));
}
#[test]
fn completed_correlated_response_survives_index_failure() {
    let mut f = Fixture::new("round", true);
    let script = f.dir.path().join("artifact-wrapper.py");
    fs::write(&script,format!(r#"#!/usr/bin/python3
import json,sys,subprocess
r=json.load(sys.stdin)
if r['operation']=='index':
 print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=False))))
 print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],request_id=r['request_id'],timestamp_ms=1,component='mrc-artifact',level='error',outcome='failed',code='artifact_index_failed',message='fixture')),file=sys.stderr);sys.exit(1)
p=subprocess.run([{binary:?},'invoke'],input=(json.dumps(r)+'\n').encode());sys.exit(p.returncode)
"#,binary=support::binary("artifact/target/debug/mrc-artifact").to_str().unwrap())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&script,fs::Permissions::from_mode(0o700)).unwrap();
    f.input["config"]["artifact"]["binary"]=json!(script);
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 2);
    assert!(v["record"].is_null());
    let results: Vec<_> = v["product"]["result"]["evidence"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "tool_result")
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["id"], "one");
    assert_stream(
        &results[0]["output"]["output"]["stdout"],
        "first",
        b"first",
        false,
        true,
    );
    assert_stream(
        &results[0]["output"]["output"]["stderr"],
        "",
        b"",
        false,
        true,
    );
    assert!(!String::from_utf8_lossy(&o.stdout).contains("fixture-secret"));
}
#[test]
fn provider_interruption_and_waiting_input_cancel_settle_explicitly() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    let mut f = Fixture::new("plain", false);
    let script = f.dir.path().join("waiting-turn.py");
    fs::write(&script,"import sys,time,pathlib\nsys.stdin.read()\npathlib.Path(sys.argv[1]).write_text('started')\ntime.sleep(30)\n").unwrap();
    let marker = f.dir.path().join("provider-started");
    f.input["config"]["turn_endpoint"] = json!({"command":"python3","args":[script,marker]});
    let child = f.spawn();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !marker.is_file() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let o = child.wait_with_output().unwrap();
    let v: Value = channels(&o);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(v["product"]["result"]["turns"], 0);
    assert_eq!(v["record"]["settlement"].as_str().is_some(), true);
    let mut child = Command::new(RUN)
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    thread::sleep(Duration::from_millis(100));
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    // Keep stdin open through settlement so EOF/input rejection cannot win the signal race.
    let o = child.wait_with_output().unwrap();
    drop(input);
    assert_eq!(o.status.code(), Some(1));
    assert!(o.stdout.is_empty());
    assert_eq!(channels(&o)["record"]["outcome"], "cancelled");
}

#[test]
fn artifact_off_uses_real_execute_without_invented_references() {
    // Omission and explicit null are both artifact-off. No Artifact binary/store required.
    for omit in [false, true] {
        let mut f = Fixture::new("off", true);
        if omit {
            f.input["config"]
                .as_object_mut()
                .unwrap()
                .remove("artifact");
        } else {
            f.input["config"]["artifact"] = Value::Null;
        }
        let (o, v) = f.run();
        assert!(o.status.success(), "{v}");
        assert_eq!(v["product"]["result"]["tool_calls_completed"], 2);
        assert_eq!(v["product"]["result"]["turns"], 2);
        assert_eq!(v["product"]["result"]["evidence"]["artifacts"], json!([]));
        assert!(!f.dir.path().join("store").exists());
        for e in v["product"]["result"]["evidence"]["history"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "tool_result")
        {
            assert!(e["output"]["reference"].is_null());
        }
    }
}
#[test]
fn opaque_continuation_is_forwarded_and_retained_without_provider_validation() {
    let f = Fixture::new("opaque", true);
    let (o, v) = f.run();
    assert!(o.status.success(), "{v}");
    let requests: Vec<Value> = fs::read_to_string(f.dir.path().join("requests"))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let final_replays: Vec<_> = v["product"]["result"]["evidence"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "continuation")
        .collect();
    assert_eq!(final_replays.len(), 2);
    let forwarded = requests[1]["input"]["context"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "continuation")
        .unwrap();
    assert_eq!(forwarded["continuation"]["output"][0]["encrypted_content"],"opaque-fixture-reasoning");
    assert!(final_replays[0]["continuation"]["output"][0].get("encrypted_content").is_none());
    assert_eq!(final_replays[0]["continuation"]["output"][0]["summary"],forwarded["continuation"]["output"][0]["summary"]);
    assert_eq!(final_replays[0]["continuation"]["extension"],forwarded["continuation"]["extension"]);
    let mut readable=forwarded.clone();
    readable["continuation"]["output"][0].as_object_mut().unwrap().remove("encrypted_content");
    assert_eq!(&readable,final_replays[0]);
    assert_eq!(forwarded["continuation"]["version"], 9);
    assert_eq!(forwarded["continuation"]["provider"], "fixture_provider");
    assert_eq!(
        forwarded["continuation"]["extension"]["reasoning"]["encrypted"],
        "unchanged"
    );
}
#[test]
fn shared_settings_shape_is_rejected_before_turn_but_provider_replay_stays_turn_owned() {
    let mut f = Fixture::new("plain", false);
    f.input["config"]["settings"]["model"] = json!("");
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(v["record"]["code"], "input_invalid");
    assert!(o.stdout.is_empty());
    assert!(!f.dir.path().join("requests").exists());

    let mut f = Fixture::new("plain", false);
    f.input["config"]["turn_endpoint"] =
        json!({"command":support::binary("turn/target/debug/mrc-turn"),"args":["invoke"]});
    f.input["input"]["history"] = json!([{"type":"continuation","continuation":{"version":9,"provider":"not-supported-by-selected-turn","output":[]}}]);
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(v["record"]["code"], "turn_failed");
    assert_eq!(v["product"]["result"]["error_details"]["stage"], "model");
    assert!(v["record"]["settlement"].as_str().is_none());
}
#[test]
fn missing_selected_endpoints_have_no_fallback_and_invalid_limits_do_not_invoke() {
    let mut f = Fixture::new("plain", false);
    f.input["config"]["turn_endpoint"]["command"] = json!("/not-installed-mrc-turn");
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(v["record"]["code"], "endpoint_spawn_failed");
    assert_eq!(v["record"]["settlement"].as_str().is_some(), false);
    let mut f = Fixture::new("round", true);
    f.input["config"]["execute_endpoint"]["command"] = json!("/not-installed-mrc-execute");
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(v["record"]["code"], "endpoint_spawn_failed");
    assert!(!f.dir.path().join("requests").exists());
    let mut f = Fixture::new("plain", false);
    f.input["config"]["max_turns"] = json!(0);
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(v["record"]["code"], "input_invalid");
    assert!(v.get("result").is_none());
    assert!(!f.dir.path().join("requests").exists());
}

#[test]
fn shared_execute_contract_rejects_invalid_shapes_before_dispatch() {
    let f = Fixture::new("invalid_arguments", true);
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(v["record"]["code"], "tool_request_invalid");
    assert_eq!(v["product"]["result"]["error_details"]["stage"], "tool");
    assert_eq!(v["record"]["settlement"].as_str().is_some(), false);
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 0);
    assert!(
        v["product"]["result"]["evidence"]["artifacts"].as_array().unwrap().is_empty()
    );
    let mut f = Fixture::new("round", true);
    f.input["config"]["artifact"]["binary"] = json!("relative-artifact-binary");
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(v["record"]["code"], "artifact_options_invalid");
    assert_eq!(v["product"]["result"]["error_details"]["stage"], "workspace");
    assert_eq!(v["record"]["settlement"].as_str().is_some(), false);
    assert!(!f.dir.path().join("requests").exists());
}
#[test]
fn lost_execute_reply_after_effect_is_uncertain_and_not_retried() {
    let mut f = Fixture::new("off", true);
    f.input["config"]["artifact"] = Value::Null;
    let script = f.dir.path().join("lost-execute-reply.py");
    let operations = f.dir.path().join("operations");
    fs::write(&script, r#"import json,sys,subprocess
r=json.load(sys.stdin)
with open(sys.argv[2], 'a') as f: f.write(r['operation']+'\n')
p=subprocess.run([sys.argv[1],"invoke"],input=(json.dumps(r)+"\n").encode(),stdout=subprocess.PIPE,stderr=subprocess.PIPE)
if r['operation']=='execute':
 assert p.returncode==0
 print('{lost');sys.exit(0)
sys.stdout.buffer.write(p.stdout);sys.exit(p.returncode)
"#).unwrap();
    f.input["config"]["execute_endpoint"] = json!({"command":"python3","args":[script,support::binary("execute/target/debug/mrc-execute"),operations]});
    let (o, v) = f.run();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(v["record"]["code"], "execute_protocol_invalid");
    assert_eq!(v["record"]["settlement"].as_str().is_some(), true);
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 0);
    assert_eq!(
        fs::read_to_string(f.dir.path().join("evidence.txt")).unwrap(),
        "retained"
    );
    assert_eq!(
        fs::read_to_string(operations).unwrap(),
        "describe\nexecute\n"
    );
    assert_eq!(
        fs::read_to_string(f.dir.path().join("requests"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

// Fault injection selects an explicit executable speaking the same public
// protocol. These fixtures invoke built Execute; there is no core-library path.
fn wait_for_file(path: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.is_file() {
        assert!(
            Instant::now() < deadline,
            "endpoint fixture did not reach {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_bounded(mut child: std::process::Child) -> Output {
    use std::io::Read;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    thread::scope(|scope| {
        let out = scope.spawn(move || {
            let mut bytes = vec![];
            stdout.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let err = scope.spawn(move || {
            let mut bytes = vec![];
            stderr.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let deadline = Instant::now() + Duration::from_secs(7);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("Run exceeded the bounded-cleanup regression watchdog");
            }
            thread::sleep(Duration::from_millis(10));
        };
        Output {
            status,
            stdout: out.join().unwrap(),
            stderr: err.join().unwrap(),
        }
    })
}

struct ReleasePipeHolder(PathBuf);
impl Drop for ReleasePipeHolder {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, "release");
    }
}

const CLEANUP_EXECUTE: &str = r#"
import json,sys,subprocess,os,signal,time,pathlib
r=json.load(sys.stdin)
with open(sys.argv[2], 'a') as f: f.write(r['operation']+'\n')
p=subprocess.run([sys.argv[1],"invoke"],input=(json.dumps(r)+"\n").encode(),stdout=subprocess.PIPE,stderr=subprocess.PIPE)
if r['operation']=='execute':
 assert p.returncode==0
 pathlib.Path(sys.argv[3]+'.reply').write_bytes(p.stdout.splitlines()[-1])
sys.stdout.buffer.write(p.stdout);sys.stdout.flush()
if r['operation']=='execute':
 if sys.argv[4]=='ignore':
  signal.signal(signal.SIGTERM,signal.SIG_IGN)
  pathlib.Path(sys.argv[3]).write_text('ready')
  time.sleep(30)
 else:
  parent=os.getpid()
  if os.fork()==0:
   signal.signal(signal.SIGTERM,signal.SIG_IGN)
   # Mark ready only after the reply-producing endpoint has exited. Keep both
   # inherited output pipes open, but perform no tool effects in this holder.
   while os.getppid()==parent: time.sleep(0.01)
   pathlib.Path(sys.argv[3]).write_text('ready')
   deadline=time.monotonic()+15
   while not pathlib.Path(sys.argv[5]).exists() and time.monotonic()<deadline: time.sleep(0.01)
   os._exit(0)
os._exit(p.returncode)
"#;

#[test]
fn bounded_cancel_of_uncooperative_execute_keeps_evidence_without_false_completion() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    let mut f = Fixture::new("round", true);
    let script = f.dir.path().join("cleanup-execute.py");
    let operations = f.dir.path().join("operations");
    let marker = f.dir.path().join("ready");
    fs::write(&script, CLEANUP_EXECUTE).unwrap();
    f.input["config"]["execute_endpoint"] = json!({"command":"python3","args":[script,support::binary("execute/target/debug/mrc-execute"),operations,marker,"ignore"]});
    let child = f.spawn();
    wait_for_file(&marker);
    let start = Instant::now();
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let o = wait_bounded(child);
    assert!(start.elapsed() < Duration::from_secs(6));
    assert_eq!(o.status.code(), Some(1));
    let v: Value = channels(&o);
    assert!(v["record"]["facts"]["cancel_work_stopped"].is_null());
    assert_eq!(v["record"]["code"], "cancelled");
    assert_eq!(v["record"]["settlement"].as_str().is_some(), true);
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 1);
    assert_eq!(v["product"]["result"]["turns"], 1);
    assert_eq!(v["product"]["result"]["evidence"]["artifacts"].as_array().unwrap().len(), 1);
    let observed: Value =
        serde_json::from_slice(&fs::read(marker.with_extension("reply")).unwrap()).unwrap();
    assert_eq!(observed["result"]["batch"]["results"][0]["status"],"completed");
    let evidence = &call_artifact(&v)["calls"][0]["delivery"]["reference"]["exchange"];
    let request: Value =
        serde_json::from_slice(&fs::read(evidence["request"].as_str().unwrap()).unwrap()).unwrap();
    let response: Value =
        serde_json::from_slice(&fs::read(evidence["stdout"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(request["request_id"],response["request_id"]);assert!(protocol::TraceId::parse(request["request_id"].as_str().unwrap()).is_ok());
    assert_eq!(response["result"]["stdout"]["excerpt"], json!({"encoding":"utf-8","data":"first","truncated":false}));
    assert_eq!(response["result"]["stdout"]["retained"]["complete"], true);
    assert_eq!(
        fs::read(PathBuf::from(evidence["directory"].as_str().unwrap()).join("output/stdout.bin"))
        .unwrap(),
        b"first"
    );
    assert_eq!(fs::read_to_string(f.dir.path().join("evidence.txt")).unwrap(),"retained");
    assert_eq!(
        fs::read_to_string(operations).unwrap(),
        "describe\nexecute\n"
    );
    assert_eq!(
        fs::read_to_string(f.dir.path().join("requests"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(
        v["product"]["result"]["evidence"]["history"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "tool_result")
            .count(),
        1
    );
    let continuation = v["product"]["result"]["evidence"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "continuation")
        .unwrap();
    assert!(continuation["continuation"]["output"][0].get("encrypted_content").is_none());
    assert_eq!(continuation["continuation"]["output"][0]["summary"][0]["text"],"unchanged");
}

#[test]
fn bounded_cancel_with_escaped_pipes_keeps_correlated_completed_reply_and_references() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    let mut f = Fixture::new("round", true);
    let script = f.dir.path().join("cleanup-execute.py");
    let operations = f.dir.path().join("operations");
    let marker = f.dir.path().join("ready");
    let release = f.dir.path().join("release");
    let _release_holder = ReleasePipeHolder(release.clone());
    fs::write(&script, CLEANUP_EXECUTE).unwrap();
    f.input["config"]["execute_endpoint"] = json!({"command":"python3","args":[script,support::binary("execute/target/debug/mrc-execute"),operations,marker,"pipes",release]});
    let child = f.spawn();
    wait_for_file(&marker);
    let start = Instant::now();
    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let o = wait_bounded(child);
    assert!(start.elapsed() < Duration::from_secs(6));
    assert_eq!(o.status.code(), Some(1));
    let v: Value = channels(&o);
    assert_eq!(v["record"]["outcome"], "failed");
    assert_eq!(v["record"]["settlement"].as_str().is_some(), true);
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 1);
    assert_eq!(v["product"]["result"]["turns"], 1);
    assert_eq!(
        call_artifact(&v)["calls"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let result = v["product"]["result"]["evidence"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "tool_result")
        .unwrap();
    assert_eq!(result["id"], "one");
    assert_eq!(
        result["output"]["output"]["stdout"]["excerpt"]["data"],
        "first"
    );
    let evidence = &result["output"]["reference"]["exchange"];
    let observed: Value =
        serde_json::from_slice(&fs::read(marker.with_extension("reply")).unwrap()).unwrap();
    for field in ["directory", "request", "stdout", "metadata"] {
        assert_eq!(
            PathBuf::from(evidence[field].as_str().unwrap()).strip_prefix(&call_artifact(&v)["location"]["directory"].as_str().unwrap()).unwrap(),
            std::path::Path::new(observed["result"]["batch"]["results"][0]["exchange"]["evidence"][field].as_str().unwrap())
        );
    }
    let retained: Value =
        serde_json::from_slice(&fs::read(evidence["stdout"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(retained["result"]["stdout"]["excerpt"]["data"], "first");
    assert_eq!(retained["result"]["stdout"]["retained"]["complete"], true);
    assert_eq!(
        fs::read(PathBuf::from(evidence["directory"].as_str().unwrap()).join("output/stdout.bin"))
        .unwrap(),
        b"first"
    );
    assert_eq!(
        fs::read_to_string(operations).unwrap(),
        "describe\nexecute\n"
    );
    assert_eq!(
        fs::read_to_string(f.dir.path().join("requests"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn bounded_interrupt_of_uncooperative_turn_emits_uncertain_outcome_not_completion() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    let mut f = Fixture::new("plain", false);
    let marker = f.dir.path().join("turn-started");
    let script = f.dir.path().join("uncooperative-turn.py");
    fs::write(&script, "import pathlib,signal,sys,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\nsys.stdin.read()\nsys.stdout.write('{partial');sys.stdout.flush()\npass # No arbitrary diagnostics on the machine error stream.\npathlib.Path(sys.argv[1]).write_text('ready')\ntime.sleep(30)\n").unwrap();
    f.input["config"]["turn_endpoint"] = json!({"command":"python3","args":[script,marker]});
    let child = f.spawn();
    wait_for_file(&marker);
    let start = Instant::now();
    kill(Pid::from_raw(child.id() as i32), Signal::SIGINT).unwrap();
    let o = wait_bounded(child);
    assert!(start.elapsed() < Duration::from_secs(6));
    assert_eq!(o.status.code(), Some(1));
    let v: Value = channels(&o);
    assert_eq!(v["record"]["code"], "cancelled");
    assert_eq!(v["record"]["settlement"].as_str().is_some(), true);
    assert_eq!(v["product"]["result"]["turns"], 0);
    assert_eq!(v["product"]["result"]["tool_calls_completed"], 0);
    assert_eq!(v["product"]["result"]["evidence"]["interaction_items"], f.input["input"]["items"]);
    assert_eq!(v["product"]["result"]["evidence"]["artifacts"], json!([]));
    assert!(!v.to_string().contains("fixture-secret"));
    assert!(!String::from_utf8_lossy(&o.stderr).contains("fixture-secret"));
}

#[test]
fn credentials_are_forwarded_but_not_retained_in_outcomes() {
    let f = Fixture::new("round", true);
    let (o, v) = f.run();
    assert!(o.status.success(), "{v}");
    assert!(!String::from_utf8_lossy(&o.stdout).contains("fixture-secret-credentials"));
    assert!(!String::from_utf8_lossy(&o.stderr).contains("fixture-secret-credentials"));
    let requests: Vec<Value> = fs::read_to_string(f.dir.path().join("requests"))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(
            request["config"]["credentials"],
            json!({"access_token":f.input["config"]["credentials"]["access_token"],"expires_at":f.input["config"]["credentials"]["expires_at"]})
        );
        assert!(request.get("account_id").is_none());
    }
}

#[test]
fn malformed_execute_failures_are_protocol_errors_with_uncertain_effects() {
    for failure in [
        json!({"version":1,"status":"failed"}),
        json!({"version":1,"status":"failed","failure":{"code":"bad"}}),
        json!({"version":1,"status":"failed","failure":{"code":"bad","effects_uncertain":"false"}}),
        json!({"version":1,"status":"failed","batch":{"failure":{"code":"bad","effects_uncertain":false}}}),
    ] {
        let mut fixture = Fixture::new("plain", true);
        fixture.input["config"]["artifact"] = Value::Null;
        let endpoint = fixture.dir.path().join("malformed-execute.py");
        fs::write(
            &endpoint,
            format!(
                "import json,sys\njson.load(sys.stdin)\nprint({:?})\nsys.exit(1)\n",
                failure.to_string()
            ),
        )
        .unwrap();
        fixture.input["config"]["execute_endpoint"] =
            json!({"command":"python3","args":[endpoint]});
        let (output, outcome) = fixture.run();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(outcome["record"]["code"], "execute_protocol_invalid");
        assert_eq!(outcome["record"]["settlement"].as_str().is_some(), true);
        assert!(!fixture.dir.path().join("requests").exists());
    }
}

#[test]
fn execute_response_requires_one_bounded_newline_frame() {
    let valid = json!({"protocol":"mrc-component","version":1,"status":"failed",
        "error":{"code":"input_invalid","message":"Fixture rejection"},
        "result":{"failure":{"code":"input_invalid","effects_uncertain":false}}})
    .to_string();
    for expression in [
        "reply",
        "reply+'\\n\\n'",
        "reply+'\\n'+reply+'\\n'",
        "reply+' '*(16*1024*1024)+'\\n'",
    ] {
        let mut fixture = Fixture::new("plain", true);
        fixture.input["config"]["artifact"] = Value::Null;
        let endpoint = fixture.dir.path().join("framing-execute.py");
        fs::write(
            &endpoint,
            format!(
                "import json,sys\njson.load(sys.stdin)\nreply={valid:?}\nsys.stdout.write({expression})\n"
            ),
        )
        .unwrap();
        fixture.input["config"]["execute_endpoint"] =
            json!({"command":"python3","args":[endpoint]});
        let (output, outcome) = fixture.run();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(outcome["record"]["code"], "execute_protocol_invalid");
        assert_eq!(outcome["record"]["settlement"], "uncertain");
        assert!(!fixture.dir.path().join("requests").exists());
    }
}

#[test]
fn turn_response_outcomes_and_exchange_exits_are_independent() {
    for (status, uncertain, code) in [("failed",false,"turn_failed"),("failed",true,"turn_failed"),("cancelled",false,"turn_failed"),("limit",false,"turn_failed")] {
        let f=Fixture::new("plain",false);
        fs::write(f.dir.path().join("turn.py"),format!(r#"import json,sys
r=json.load(sys.stdin)
e=dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],timestamp_ms=1,component='mrc-turn',request_id=r['request_id'],level='error',outcome={status:?},code='provider_response_failed',message='Fixture failure')
if {}: e['settlement']='uncertain'
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=False,provider_error=dict(category='known_failure')))))
print(json.dumps(e),file=sys.stderr);sys.exit(1)
"#,if uncertain {"True"}else{"False"})).unwrap();
        let (o,v)=f.run();assert_eq!(o.status.code(),Some(1));
        assert_eq!(v["record"]["code"],code);assert_eq!(v["record"]["settlement"].is_string(),uncertain);
        assert_eq!(v["product"]["result"]["turns"],0);
        assert_eq!(v["product"]["result"]["evidence"]["model_responses"][0]["product"]["result"]["provider_error"]["category"],"known_failure");
    }
}

#[test]
fn malformed_turn_outcomes_do_not_establish_settlement() {
    let valid = json!({"protocol":"mrc-component","version":1,"status":"failed",
        "error":{"code":"provider_response_failed","message":"Fixture failure"}});
    let mut replies = vec![json!({"version":1,"status":"failed","error":"old_form"})];
    for (field, value) in [
        ("protocol", json!("other")),
        ("status", json!("unknown")),
        ("result", json!({})),
        ("settlement", json!(null)),
        ("unknown", json!(true)),
        ("error", json!({"code":"bad-code","message":"Failure"})),
    ] {
        let mut reply = valid.clone();
        reply[field] = value;
        replies.push(reply);
    }
    let mut reply = valid.clone();
    reply["status"] = json!("cancelled");
    reply["settlement"] = json!("uncertain");
    replies.push(reply);
    for (reply, exit) in replies.into_iter().map(|r| (r, 0)).chain([(valid, 1)]) {
        let f = Fixture::new("plain", false);
        fs::write(
            f.dir.path().join("turn.py"),
            format!(
                "import json,sys\njson.load(sys.stdin)\nprint({:?})\nsys.exit({exit})\n",
                reply.to_string()
            ),
        )
        .unwrap();
        let (_, out) = f.run();
        assert_eq!(out["record"]["code"], "turn_protocol_invalid");
        assert_eq!(out["record"]["settlement"].as_str().is_some(), true);
    }
}

#[test]
fn turn_response_requires_one_bounded_newline_frame() {
    let valid = json!({"protocol":"mrc-component","version":1,"status":"failed",
        "error":{"code":"provider_response_failed","message":"Fixture failure"}})
    .to_string();
    for expression in [
        "reply",          // Complete JSON, but no terminating newline.
        "reply+'\\n\\n'", // Two frames, not one response.
        "reply+'\\n'+reply+'\\n'",
        "reply+' '*(16*1024*1024)+'\\n'", // JSON whitespace still counts.
    ] {
        let f = Fixture::new("plain", false);
        fs::write(
            f.dir.path().join("turn.py"),
            format!(
                "import json,sys\njson.load(sys.stdin)\nreply={valid:?}\nsys.stdout.write({expression})\n"
            ),
        )
        .unwrap();
        let (_, out) = f.run();
        assert_eq!(out["record"]["code"], "turn_protocol_invalid");
        assert_eq!(out["record"]["settlement"].as_str().is_some(), true);
        assert_eq!(out["product"]["result"]["turns"], 0);
    }
}

#[test]
fn known_provider_completion_without_deliverable_output_is_a_limit_not_a_turn() {
    for (turn,valid) in [(json!({"provider_completed":true}),true),(json!({"provider_completed":false}),false),(json!({"provider_completed":true,"text":"partial"}),false)] {
        let f=Fixture::new("plain",false);
        fs::write(f.dir.path().join("turn.py"),format!(r#"import json,sys
r=json.load(sys.stdin)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=False,turn=json.loads({:?})))))
print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],timestamp_ms=1,component='mrc-turn',request_id=r['request_id'],level='error',outcome='limit',code='response_limit',message='Output limit')),file=sys.stderr);sys.exit(1)
"#,turn.to_string())).unwrap();
        let (_,v)=f.run();assert_eq!(v["record"]["code"],if valid {"turn_failed"}else{"turn_protocol_invalid"});
        assert_eq!(v["product"]["result"]["turns"],0);
        assert_eq!(v["product"]["result"]["evidence"]["interaction_items"],f.input["input"]["items"]);
    }
}

#[test]
fn response_has_one_outcome_and_preserves_complete_owned_result() {
    let mut f = Fixture::new("plain", false);
    f.input["request_id"] = json!("caller-correlation");
    let (out, response) = f.run();
    assert!(out.status.success());
    assert_eq!(response["product"][ "protocol"], "mrc-component");
    assert_eq!(response["product"][ "version"], 1);
    assert!(response["product"].get("status").is_none());
    assert_eq!(response["product"][ "request_id"], "caller-correlation");
    assert!(response["product"].get("error").is_none());
    assert!(response["product"].get("settlement").is_none());
    let result = &response["product"][ "result"];
    assert_eq!(result["texts"], json!(["done"]));
    assert_eq!(result["turns"], 1);
    assert_eq!(result["evidence"]["history"].as_array().unwrap().len(), 2);
    for field in ["summary", "version", "status", "error", "effects_uncertain"] {
        assert!(
            result.get(field).is_none(),
            "unexpected result field {field}"
        );
    }
}

#[test]
fn broken_response_pipe_is_session_failure_not_delivered_completion() {
    let f = Fixture::new("plain", false);
    let mut child = Command::new(RUN)
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{}\n", f.input).as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(channels(&out)["record"]["outcome"],"delivery_failed");
    assert_eq!(
        fs::read_to_string(f.dir.path().join("requests"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn turn_response_accepts_opaque_provider_object_but_not_other_json_shapes() {
    for provider in [json!({"future":[null,{"reason":"opaque"}]}),Value::Null,json!([]),json!("bad")] {
        let f=Fixture::new("plain",false);
        fs::write(f.dir.path().join("turn.py"),format!(r#"import json,sys
r=json.load(sys.stdin)
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=False,provider_response=json.loads({:?})))))
print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=str(__import__('uuid').uuid4()),instance_id=str(__import__('uuid').uuid4()),component_version='test',facts_version=1,facts=dict(),disposition='terminal',trace_id=r['trace_id'],timestamp_ms=1,component='mrc-turn',request_id=r['request_id'],level='error',outcome='failed',code='provider_response_failed',message='Failed')),file=sys.stderr);sys.exit(1)
"#,provider.to_string())).unwrap();
        let (o,v)=f.run();assert_eq!(o.status.code(),Some(1));
        assert_eq!(v["record"]["code"],if provider.is_object(){"turn_failed"}else{"turn_protocol_invalid"});
    }
}

#[test]
fn duplicate_keys_in_dependency_replies_are_protocol_errors() {
    for (endpoint, raw, code) in [
        ("turn_endpoint", r#"{"protocol":"mrc-component","version":1,"status":"completed","result":{"text":"ok","calls":[],"continuation":{"items":[{"a":1,"\u0061":2}]}}}"#, "turn_protocol_invalid"),
        ("turn_endpoint", r#"{"protocol":"mrc-component","version":1,"status":"completed","result":{"text":"ok","calls":[],"continuation":{}},"provider_response":{"a":1,"a":2}}"#, "turn_protocol_invalid"),
        ("execute_endpoint", r#"{"protocol":"mrc-component","version":1,"status":"failed","error":{"code":"bad","message":"Failure"},"result":{"failure":{"code":"bad","effects_uncertain":false,"details":{"a":1,"a":2}}}}"#, "execute_protocol_invalid"),
    ] {
        let mut f = Fixture::new("plain", false);
        f.input["config"]["artifact"] = Value::Null;
        // Request Execute only for the Execute boundary case.
        if endpoint == "execute_endpoint" {
            f.input["config"]["tool_binaries"] = json!(["fixture"]);
        }
        f.input["config"][endpoint] = json!({"command":"python3","args":["-c",format!(
            "import sys;sys.stdin.buffer.readline();print({raw:?})"
        )]});
        let (output, outcome) = f.run();
        assert_eq!(output.status.code(),Some(1));
        assert_eq!(outcome["record"]["code"], code);
        assert_eq!(outcome["record"]["settlement"], "uncertain");
        assert_eq!(outcome["product"]["result"]["tool_calls_completed"], 0);
        let exchanges=if endpoint=="turn_endpoint" {&outcome["product"]["result"]["evidence"]["model_responses"]}else{&outcome["product"]["result"]["evidence"]["execution_responses"]};
        assert_eq!(exchanges.as_array().unwrap().len(),1);
        assert_eq!(exchanges[0]["product_valid"],false);
    }
}

#[test]
fn forensic_nested_fields_do_not_override_execute_public_delivery() {
    for extra in [
        json!({"error":{"code":"bad","message":"Contradictory completion"}}),
        json!({"settlement":"uncertain"}),
        json!({"error":null}),
        json!({"settlement":null}),
    ] {
        let mut f = Fixture::new("off", true);
        f.input["config"]["artifact"] = Value::Null;
        let wrapper = f.dir.path().join("contradictory-execute.py");
        fs::write(&wrapper, format!(r#"
import json,subprocess,sys
request=sys.stdin.buffer.readline()
p=subprocess.run([sys.argv[1],'invoke'],input=request,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
assert p.returncode==0
reply=json.loads(p.stdout)
if json.loads(request)['operation']=='execute':
 assert reply['result']['status']=='completed'
 reply['result']['batch']['results'][0]['response'].update(json.loads({:?}))
print(json.dumps(reply))
"#, extra.to_string())).unwrap();
        f.input["config"]["execute_endpoint"] = json!({"command":"python3","args":[wrapper,support::binary("execute/target/debug/mrc-execute")]});
        let (output, outcome) = f.run();
        assert!(output.status.success(),"{outcome}");
        assert_eq!(outcome["product"]["result"]["tool_calls_completed"],2);
        assert_eq!(outcome["product"]["result"]["turns"],2);
        assert_eq!(fs::read_to_string(f.dir.path().join("requests")).unwrap().lines().count(),2);
    }
}

#[test]
fn all_validated_model_response_data_is_retained_in_order_including_failures() {
    let mut f=Fixture::new("off",true);
    let original=fs::read_to_string(f.dir.path().join("turn.py")).unwrap();
    fs::write(f.dir.path().join("turn.py"),original.replace("result=dict(result_complete=True,turn=", "result=dict(provider_response={'id':'provider-id','future':[None,{'x':True}]},result_complete=True,turn=")).unwrap();
    f.input["config"]["artifact"]=Value::Null;
    let (o,v)=f.run();assert!(o.status.success());
    let replies=v["product"]["result"]["evidence"]["model_responses"].as_array().unwrap();assert_eq!(replies.len(),2);
    for (i,reply) in replies.iter().enumerate() {
        assert_eq!(reply["product"]["result"]["turn"]["usage"],json!({"input_tokens":1}));
        assert_eq!(reply["product"]["result"]["provider_response"],json!({"id":"provider-id","future":[null,{"x":true}]}));
        assert_eq!(reply["product"]["result"]["turn"]["continuation"],v["product"]["result"]["evidence"]["history"].as_array().unwrap().iter().filter(|e|e["type"]=="continuation").nth(i).unwrap()["continuation"]);
    }
    let f=Fixture::new("failure",false);let (o,v)=f.run();assert_eq!(o.status.code(),Some(1));
    let failed=&v["product"]["result"]["evidence"]["model_responses"][0];assert_eq!(failed["product_valid"],false);
    assert_eq!(failed["observation"]["terminal_summary"]["code"],"provider_response_failed");assert!(failed.get("product").is_none());
}

#[test]
fn tool_rejection_is_ordinary_model_input_with_or_without_artifacts() {
    for (mode, artifacts) in [("tool_failure", false), ("tool_failure", true), ("partial_failure", false)] {
        let mut f = Fixture::new(mode, true);
        if !artifacts { f.input["config"].as_object_mut().unwrap().remove("artifact"); }
        let (o, v) = f.run();
        assert!(o.status.success(), "{v}");
        assert!(v["record"].is_null());
        assert_eq!(v["product"]["result"]["turns"], 2);
        assert_eq!(v["product"]["result"]["tool_calls_completed"], 2);
        let h = v["product"]["result"]["evidence"]["history"].as_array().unwrap();
        let results: Vec<_> = h.iter().filter(|e| e["type"] == "tool_result").collect();
        assert_eq!(results[0]["output"]["output"]["error"]["code"],
            if mode == "partial_failure" { "timeout" } else { "invalid_arguments" });
        assert_eq!(results[1]["output"]["output"]["command_success"], true);
    }
}

#[test]
fn cooperative_provider_cancel_preserves_uncertainty_and_reports_stopped_work() {
    use nix::{sys::signal::{kill,Signal},unistd::Pid};
    let f=Fixture::new("plain",false);
    fs::write(f.dir.path().join("turn.py"),r#"import json,pathlib,signal,sys,uuid
r=json.load(sys.stdin)
def finish(signum,frame):
    report=dict(protocol='mrc-message',version=2,record='report',report_id=str(uuid.uuid4()),
        instance_id=str(uuid.uuid4()),component='mrc-turn',component_version='test',
        trace_id=r['trace_id'],request_id=r['request_id'],timestamp_ms=1,level='error',
        disposition='terminal',code='cancelled',message='Provider outcome unknown',
        facts_version=1,facts={},outcome='failed',settlement='uncertain')
    print(json.dumps(report),file=sys.stderr,flush=True)
    sys.exit(1)
signal.signal(signal.SIGTERM,finish)
pathlib.Path(sys.argv[2]).touch()
signal.pause()
"#).unwrap();
    let child=f.spawn();
    let deadline=Instant::now()+Duration::from_secs(10);
    while !f.dir.path().join("requests").is_file() {
        assert!(Instant::now()<deadline,"Turn did not start");
        thread::sleep(Duration::from_millis(10));
    }
    kill(Pid::from_raw(child.id() as i32),Signal::SIGTERM).unwrap();
    let output=child.wait_with_output().unwrap();
    assert_eq!(output.status.code(),Some(1));
    let result=channels(&output);
    assert_eq!(result["record"]["settlement"],"uncertain");
    assert_eq!(result["record"]["facts"]["cancel_work_stopped"],true);
}
