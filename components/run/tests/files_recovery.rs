//! Synthetic Turn + real Run/Execute/Files/State through public protocols.
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::{Command, Stdio}};
mod support;
const TRACE: &str = "12345678-1234-4234-8234-123456789abc";
fn invoke(binary: &Path, request: Value) -> Value {
    let mut child=Command::new(binary).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();
    let out=child.wait_with_output().unwrap();
    assert!(out.status.success(),"stdout: {}\nstderr: {}",String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}
fn state(binary: &Path, db: &Path, operation: &str, input: Value) -> Value {
    invoke(binary,json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,
        "operation":operation,"input":input,"config":{"database_path":db}}))
}
const TURN: &str = r#"import hashlib,json,sys
r=json.loads(sys.stdin.buffer.readline())
assert r['trace_id']=='12345678-1234-4234-8234-123456789abc'
results=[e for e in r['input']['context'] if e['type']=='tool_result']
if not results:
 calls=[dict(id='missing',name='list_dir',arguments=dict(path='terminal-tui'))]
 text=''
elif len(results)==1:
 assert results[0]['id']=='missing'
 result=results[0]['output']['output']
 assert result['is_error'] is True and result['error']['code']=='file_not_found'
 assert 'not found' in result['error']['message']
 assert result['effects']['applied']==[]
 calls=[dict(id='corrected',name='list_dir',arguments=dict(path='terminal-ui'))]
 text=''
elif len(results)==2:
 assert [e['id'] for e in results]==['missing','corrected']
 assert results[0]['output']['output']['is_error'] is True
 assert results[1]['output']['output']['entries'][0]['relative_path']=='source.rs'
 calls=[dict(id='bad-hash',name='write',arguments=dict(path='terminal-ui/source.rs',content='replacement',mode='replace',expected_sha256='a'*66))]
 text=''
elif len(results)==3:
 result=results[2]['output']['output']
 assert result['is_error'] is True and result['error']['code']=='invalid_request'
 assert result['effects']['applied']==[]
 assert '64 lowercase hexadecimal' in result['error']['message']
 calls=[dict(id='valid-hash',name='write',arguments=dict(path='terminal-ui/source.rs',content='replacement',mode='replace',expected_sha256=hashlib.sha256(b'source').hexdigest()))]
 text=''
else:
 assert [e['id'] for e in results]==['missing','corrected','bad-hash','valid-hash']
 assert results[3]['output']['output']['applied'][0]['operation']=='replaced'
 calls=[];text='Corrected path and arguments and completed.'
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation={'opaque':'fixture'})))))
"#;
#[test]
fn missing_path_and_invalid_arguments_return_to_model_for_correction_and_are_recorded() {
    let root=support::root();
    let build=Command::new(env!("CARGO")).args(["build","--locked","--manifest-path"])
        .arg(root.join("tools/files/Cargo.toml"))
        .arg("--target-dir")
        .arg(std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from)
            .unwrap_or_else(||root.join("tools/files/target")))
        .output().unwrap();
    assert!(build.status.success(),"{}",String::from_utf8_lossy(&build.stderr));
    let dir=tempfile::tempdir().unwrap();let cwd=dir.path().join("project");
    fs::create_dir_all(cwd.join("terminal-ui")).unwrap();fs::write(cwd.join("terminal-ui/source.rs"),"source").unwrap();
    let turn=dir.path().join("turn.py");fs::write(&turn,TURN).unwrap();
    let db=dir.path().join("state.sqlite");let state_bin=support::binary("state/target/debug/mrc-state");
    state(&state_bin,&db,"database_init",json!({"create_only":true}));
    let files=support::binary("tools/files/target/debug/mrc-tool-files");
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"run",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"Inspect the terminal UI."}}]},
        "config":{"credentials":{"type":"snapshot","access_token":"synthetic-secret","expires_at":9999999999u64},
            "settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"},
            "turn_endpoint":{"command":"python3","args":[turn]},
            "execute_endpoint":{"command":support::binary("execute/target/debug/mrc-execute"),"args":["invoke"]},
            "tool_binaries":[files],"tool_config":{files.to_str().unwrap():{"cwd":cwd}},
            "recording":{"state_endpoint":{"command":state_bin,"args":["invoke"]},"database_path":db,
                "scope":{"type":"scoped","scope_id":"scope","expected_history_head":0}},
            "max_turns":5}});
    let product=invoke(Path::new(env!("CARGO_BIN_EXE_mrc-run")),request);
    assert_eq!(product["result"]["result_complete"],true);
    assert_eq!(product["result"]["turns"],5);
    assert_eq!(product["result"]["tool_calls_completed"],4);
    assert_eq!(product["result"]["recording"]["settlement_confirmed"],true);
    let history=state(&state_bin,&db,"history_read",json!({"scope_id":"scope","after_ordinal":0,"limit":10}));
    let row=&history["result"]["entries"][0];assert_eq!(row["outcome"],"completed");
    let results:Vec<_>=row["conversation"].as_array().unwrap().iter().filter(|v|v["kind"]=="tool_result").collect();
    assert_eq!(results.len(),4);
    assert!(row.to_string().contains("file_not_found"));
    assert!(row.to_string().contains("invalid_request"));
    assert!(row.to_string().contains("Corrected path and arguments and completed."));
    assert!(!row.to_string().contains("synthetic-secret"));
    assert_eq!(fs::read_to_string(cwd.join("terminal-ui/source.rs")).unwrap(),"replacement");
}
