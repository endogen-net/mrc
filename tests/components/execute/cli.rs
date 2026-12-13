use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

fn invoke(request: Value) -> (std::process::ExitStatus, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-execute")).arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{request}\n").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    (
        output.status,
        serde_json::from_slice(if output.stdout.is_empty(){&output.stderr}else{&output.stdout}).unwrap(),
    )
}

fn exec_binary() -> std::path::PathBuf {
    static BINARY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    BINARY
        .get_or_init(|| {
            if let Some(target)=std::env::var_os("CARGO_TARGET_DIR"){let binary=std::path::PathBuf::from(target).join("debug/mrc-tool-exec");assert!(binary.is_file(),"build tool first");return binary;}
            let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../tools/exec/Cargo.toml");
            let o = Command::new(env!("CARGO"))
                .args(["build", "--locked", "--offline", "--manifest-path"])
                .arg(&manifest)
                .output()
                .expect("build shell-tool executable");
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            manifest
                .parent()
                .unwrap()
                .join("target/debug/mrc-tool-exec")
                .canonicalize()
                .unwrap()
        })
        .clone()
}

#[test]
fn rejected_inputs_do_not_establish_trusted_correlation() {
    for id in [json!("request-1"), json!(""), json!("x".repeat(257)), json!(false)] {
        let (exit, response) = invoke(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
            "operation":"execute","input":{},"config":{"paths":[]},"request_id":id}));
        assert_eq!(exit.code(),Some(2));
        assert_eq!(response["protocol"], "mrc-message");
        assert_eq!(response["outcome"],"rejected");
        assert_eq!(response["code"], "input_invalid");
        assert!(response["message"].is_string());
        assert!(response.get("failure").is_none());
        assert!(response.get("settlement").is_none());
        assert!(response.get("request_id").is_none());assert!(response.get("trace_id").is_none());
    }
}

#[test]
fn catalogue_only_discovery_does_not_weaken_execution_route_guards() {
    let d=tempfile::tempdir().unwrap();
    let tool=d.path().join("routed-tool");let marker=d.path().join("executed");
    fs::write(&tool,format!(r#"#!/usr/bin/python3
import json,sys
r=json.load(sys.stdin)
if r['operation']=='describe_tools':
 print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(tools=[dict(version=1,name='goal_get',description='Fixture',parameters={{'type':'object'}},runtime_target='goal')]))))
else:
 open({:?},'w').write('executed')
 sys.exit(9)
"#,marker.to_str().unwrap())).unwrap();
    fs::set_permissions(&tool,fs::Permissions::from_mode(0o700)).unwrap();
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "operation":"describe","input":{},"config":{"paths":[tool]}});
    let (exit,response)=invoke(request.clone());
    assert_eq!(exit.code(),Some(1),"{response}");
    assert!(response.to_string().contains("runtime_route_missing"),"{response}");
    let mut catalogue=request.clone();catalogue["config"]["catalog_only"]=json!(true);
    let (exit,response)=invoke(catalogue);
    assert!(exit.success(),"{response}");
    assert_eq!(response["result"]["discovery"]["descriptions"][0]["runtime_target"],"goal");
    let pinned=response["result"]["discovery"]["catalog"].clone();
    let mut execute=request;execute["operation"]=json!("execute");
    execute["input"]=json!({"calls":[{"id":"one","name":"goal_get","arguments":{}}]});
    execute["config"]["catalog_only"]=json!(true);
    let (exit,response)=invoke(execute.clone());
    assert_eq!(exit.code(),Some(2),"{response}");
    execute["config"].as_object_mut().unwrap().remove("catalog_only");
    let (exit,response)=invoke(execute.clone());
    assert_eq!(exit.code(),Some(1),"{response}");
    execute["config"]=json!({"paths":[],"catalog":pinned});
    let (exit,response)=invoke(execute);
    assert_eq!(exit.code(),Some(1),"{response}");
    assert_eq!(response["result"]["failure"]["code"],"runtime_route_missing");
    assert!(response["result"].get("discovery").is_none());
    assert!(!marker.exists(),"discovery must never execute tools");
}

#[test]
fn unusable_stdout_is_not_a_delivered_outcome() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-execute")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    drop(child.stdout.take());
    child.stdin.take().unwrap().write_all(b"{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"00000000-0000-0000-0000-000000000001\",\"operation\":\"execute\",\"input\":{\"calls\":[]},\"config\":{\"paths\":[]}}\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8(output.stderr).unwrap().contains("output_delivery_failed"));
}

#[test]
fn aggregate_response_overflow_is_explicit_after_completed_tool_effects() {
    let d = tempfile::tempdir().unwrap();
    let tool = d.path().join("large-tool");
    let marker = d.path().join("completed-effect");
    fs::write(&tool, format!("#!/usr/bin/python3\nimport json, sys\nr=json.load(sys.stdin)\nif r['operation'] == 'describe_tools':\n print(json.dumps({{'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{{'tools':[{{'version':1,'name':'large','description':'fixture','parameters':{{'type':'object'}}}}]}}}})); sys.exit(0)\nopen({:?},'w').write('effect')\nprint(json.dumps({{'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{{'data':'x'*(8*1024*1024)}}}}))\n", marker.to_str().unwrap())).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let (exit, response) = invoke(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "operation":"execute","request_id":"large-result","input":{"calls":[
            {"id":"one","name":"large","arguments":{}}]},
        "config":{"paths":[tool]}}));
    assert_eq!(exit.code(), Some(1), "{response}");
    assert!(marker.exists());
    assert!(response.get("status").is_none());
    assert_eq!(response["request_id"], "large-result");
    assert_eq!(response["result"]["payloads_complete"], false);
    assert_eq!(response["result"]["operation_status"], "completed");
    assert_eq!(response["result"]["calls_attempted"], 1);
    assert_eq!(response["result"]["calls_completed"], 1);
    assert_eq!(response["result"]["storage_selected"], false);
    assert!(response["result"].get("batch").is_none());
    assert!(serde_json::to_vec(&response).unwrap().len() <= 16_777_216);
}

#[test]
fn built_shell_tool_discovery_execution_recording_and_rejection() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let d = tempfile::tempdir().unwrap();
    let tool = exec_binary();
    let (s, discovery) = invoke(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "operation":"describe","input":{},"config":{"paths":[tool]}}));
    assert!(s.success(), "{discovery}");
    assert_eq!(discovery["trace_id"], "00000000-0000-0000-0000-000000000001");
    let description = &discovery["result"]["discovery"]["descriptions"][0];
    assert_eq!(description["name"], "exec");
    assert!(description["parameters"]["required"].as_array().unwrap()
        .contains(&json!("command")));
    let catalog=&discovery["result"]["discovery"]["catalog"];
    for config in [json!({"paths":[tool],"timeout_seconds":10}),
                   json!({"paths":[],"catalog":catalog,"timeout_seconds":10})] {
        let (s, response) = invoke(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
            "operation":"execute","input":{"calls":[{"id":"bytes","name":"exec",
            "arguments":{"command":"printf '\\377ok'; printf err >&2; exit 7",
            "cwd":d.path(),"timeout_seconds":2,"max_output_bytes":64}}]},"config":config}));
        assert!(s.success(), "{response}");
        assert_eq!(response["result"]["status"],"completed","{response}");
        if config.get("catalog").is_some() {
            assert!(response["result"].get("discovery").is_none());
        } else {
            assert_eq!(&response["result"]["discovery"]["catalog"],catalog);
            assert_eq!(response["result"]["discovery"]["exchanges"].as_array().unwrap().len(),1);
        }
        let reply = &response["result"]["batch"]["results"][0]["response"];
        assert!(protocol::report::uuid(reply["request_id"].as_str().unwrap()).is_ok());assert_ne!(reply["request_id"],"bytes");
        assert_eq!(reply["trace_id"],response["trace_id"]);
        assert!(reply.get("status").is_none());
        let result = &reply["result"];
        assert_eq!(result["exit_code"], 7);
        assert_eq!(result["command_success"], false);
        assert_eq!(result["process_settled"], true);
        for (stream, bytes) in [("stdout", b"\xffok".as_slice()), ("stderr", b"err".as_slice())] {
            let excerpt=&result[stream]["excerpt"];
            let actual=match excerpt["encoding"].as_str().unwrap() {
                "utf-8"=>excerpt["data"].as_str().unwrap().as_bytes().to_vec(),
                "base64"=>STANDARD.decode(excerpt["data"].as_str().unwrap()).unwrap(),
                other=>panic!("unexpected encoding: {other}"),
            };
            assert_eq!(actual, bytes);
            assert_eq!(result[stream]["eof"], true);
            assert!(result[stream]["retained"].is_null());
        }
    }
    let marker = d.path().join("must-not-exist");
    let (s, response) = invoke(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "operation":"execute","input":{"calls":[{"id":"invalid","name":"exec",
        "arguments":{"command":format!("touch {}", marker.display()),"cwd":d.path(),
        "timeout_seconds":3601,"max_output_bytes":64}}]},"config":{"paths":[tool]}}));
    // The tool delivered a rejection. The command must never have run.
    assert!(s.success(), "{response}");
    assert_eq!(response["result"]["batch"]["status"], "completed", "{response}");
    let rejection=&response["result"]["batch"]["results"][0]["delivery"]["output"];
    assert_eq!(rejection["result_complete"], false);
    assert_eq!(rejection["operation_status"], "failed");
    assert_eq!(rejection["error"]["code"], "invalid_arguments");
    assert!(!marker.exists());

    let (s, failed) = invoke(json!({"protocol":"mrc-component","version":1,
        "trace_id":"00000000-0000-0000-0000-000000000001","operation":"execute",
        "input":{"calls":[{"id":"bad","name":"unknown","arguments":{}}]},
        "config":{"paths":[],"catalog":catalog}}));
    assert_eq!(s.code(),Some(1),"{failed}");
    assert!(failed["result"].get("discovery").is_none());
    assert_eq!(failed["result"]["batch"]["failure"]["code"],"unknown_tool");
    assert_eq!(failed["result"]["batch"]["results"],json!([]));
}

#[test]
fn built_shell_tool_timeout_is_delivered_and_next_call_runs() {
    let d = tempfile::tempdir().unwrap();
    let arguments = |command: &str| json!({"command":command,"cwd":d.path(),
        "timeout_seconds":1,"max_output_bytes":64});
    let marker = d.path().join("never");
    let (s, response) = invoke(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001",
        "operation":"execute","input":{"calls":[
            {"id":"timeout","name":"exec","arguments":arguments("printf prefix; sleep 30")},
            {"id":"never","name":"exec","arguments":arguments(&format!("touch {}", marker.display()))}
        ]},"config":{"paths":[exec_binary()],"timeout_seconds":10}}));
    assert_eq!(s.code(), Some(0), "{response}");
    assert_eq!(response["result"]["batch"]["status"], "completed", "{response}");
    let results = response["result"]["batch"]["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    let reply = &results[0]["response"];
    assert!(reply.get("status").is_none());
    assert_eq!(reply["result"]["result_complete"], false);
    assert!(results[0]["exchange"].get("stderr_base64").is_none());
    let reports=&results[0]["exchange"]["observed_reports"];
    assert!(reports["observation_ref"]["observation_id"].is_string());
    assert!(!reports["report_refs"].as_array().unwrap().is_empty());
    assert_eq!(reports["terminal_summary"]["outcome"],"limit"); // tool timeout; Execute still delivers the opaque product and continues
    assert_eq!(reply["result"]["process_settled"], true);
    assert_eq!(reply["result"]["stdout"]["excerpt"]["encoding"], "utf-8");
    assert_eq!(reply["result"]["stdout"]["excerpt"]["data"], "prefix");
    assert!(marker.exists());
}

fn captured(out: &std::process::Output) -> (Value, std::collections::BTreeMap<String,Vec<u8>>) {
    use base64::{Engine,engine::general_purpose::STANDARD};
    use protocol::validation::Validate;
    let mut files=std::collections::BTreeMap::<String,Vec<u8>>::new();
    let mut ended=std::collections::BTreeSet::new();
    let mut product=None;
    for line in out.stdout.split(|b|*b==b'\n').filter(|l|!l.is_empty()) {
        let value:Value=serde_json::from_slice(line).unwrap();
        assert!(product.is_none(),"no frames after terminal product");
        if value["protocol"]=="mrc-execute-capture" {
            assert!(line.len()<=mrc_wire_execute::execute::CAPTURE_FRAME_BYTES);
            let frame:mrc_wire_execute::execute::CaptureFrame=serde_json::from_value(value).unwrap();
            frame.validate().unwrap();
            assert!(!ended.contains(&frame.path));
            let bytes=files.entry(frame.path.clone()).or_default();
            assert_eq!(bytes.len() as u64,frame.offset);
            bytes.extend(STANDARD.decode(frame.data).unwrap());
            if frame.eof {ended.insert(frame.path);}
        }else{product=Some(value);}
    }
    assert_eq!(ended.len(),files.len());
    (product.expect("terminal product"),files)
}

#[test]
fn capture_transfers_exact_large_output_without_any_artifact_configuration() {
    let exec=exec_binary();
    let d=tempfile::tempdir().unwrap();
    let request=json!({"trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"capture","protocol":"mrc-component","version":1,"operation":"execute","input":{"calls":[{"id":"large","name":"exec","arguments":{"command":"head -c 1200000 /dev/zero","cwd":d.path(),"max_output_bytes":64}}]},"config":{"paths":[exec],"capture":true}});
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-execute")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{request}\n").as_bytes()).unwrap();
    let out=child.wait_with_output().unwrap();
    assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
    let (value,files)=captured(&out);
    let call=&value["result"]["batch"]["results"][0];
    assert_eq!(call["status"],"completed");
    assert!(call["delivery"]["reference"].is_null());
    let dir=call["exchange"]["evidence"]["directory"].as_str().unwrap();
    assert!(!std::path::Path::new(dir).is_absolute());
    assert_eq!(files[&format!("{dir}/output/stdout.bin")],vec![0;1200000]);
    let response:Value=serde_json::from_slice(&files[&format!("{dir}/protocol.stdout")]).unwrap();
    assert!(protocol::report::uuid(response["request_id"].as_str().unwrap()).is_ok());assert_ne!(response["request_id"],"large");
    assert_eq!(response["result"]["stdout"]["retained"]["bytes_written"],1200000);
    // Temporary capture is private and removed after transfer.
    let scratch=response["result"]["stdout"]["retained"]["path"].as_str().unwrap();
    assert!(!std::path::Path::new(scratch).exists());
    assert_eq!(fs::read_dir(d.path()).unwrap().count(),0);
}

#[test]
fn cancellation_transfers_partial_evidence_and_settlement() {
    let d=tempfile::tempdir().unwrap();
    let tool=d.path().join("slow.py");
    fs::write(&tool,r#"#!/usr/bin/python3
import json,pathlib,sys,time
r=json.load(sys.stdin)
if r['operation']=='describe_tools':
 print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(tools=[dict(version=1,name='slow',description='fixture',parameters=dict(type='object'))]))));sys.exit()
pathlib.Path(sys.argv[0]+'.started').touch()
print('partial',flush=True)
time.sleep(30)
"#).unwrap();
    fs::set_permissions(&tool,fs::Permissions::from_mode(0o700)).unwrap();
    let req=json!({"trace_id":"12345678-1234-4234-8234-123456789abc","protocol":"mrc-component","version":1,"operation":"execute","input":{"calls":[{"id":"a","name":"slow","arguments":{}}]},"config":{"paths":[tool],"capture":true}});
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-execute")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{req}\n").as_bytes()).unwrap();
    let started=tool.with_extension("py.started");
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(5);
    while !started.exists(){assert!(std::time::Instant::now()<deadline);std::thread::sleep(std::time::Duration::from_millis(10));}
    unsafe{libc::kill(child.id() as i32,libc::SIGTERM);}
    let out=child.wait_with_output().unwrap();
    assert_eq!(out.status.code(),Some(1));
    let reports = String::from_utf8_lossy(&out.stderr);
    assert!(reports.lines().map(|line|serde_json::from_str::<Value>(line).unwrap())
        .filter(|r| r["disposition"] == "terminal").all(|r| r["facts"]["cancel_work_stopped"].is_null()));
    let (value,files)=captured(&out);
    let call=&value["result"]["batch"]["results"][0];
    // Stopping the process does not establish whether its operation had effects.
    assert_eq!(value["result"]["status"],"failed");
    assert_eq!(call["failure"]["code"],"cancelled");
    assert_eq!(call["failure"]["effects_uncertain"],true);
    assert_ne!(call["status"],"completed");
    assert_eq!(call["exchange"]["process"]["settled"],true);
    let dir=call["exchange"]["evidence"]["directory"].as_str().unwrap();
    assert_eq!(files[&format!("{dir}/protocol.stdout")],b"partial\n");
}

#[test]
fn primary_failure_survives_broken_product_delivery_with_explicit_cause(){
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-execute")).arg("invoke").env_remove("MRC_ERROR_SOCKET").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"external-request","operation":"describe","input":{},"config":{"paths":["/mrc-synthetic-no-such-executable"]}});
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();let result=child.wait_with_output().unwrap();assert_eq!(result.status.code(),Some(3));
    let reports:Vec<Value>=result.stderr.split(|b|*b==b'\n').filter(|b|!b.is_empty()).map(|b|serde_json::from_slice(b).unwrap()).filter(|v:&Value|v["record"]=="report").collect();
    let terminals:Vec<_>=reports.iter().filter(|r|r["disposition"]=="terminal").collect();assert_eq!(terminals.len(),2);
    assert_eq!(terminals[1]["outcome"],"delivery_failed");assert_eq!(terminals[1]["causes"],json!([terminals[0]["report_id"]]));
    assert!(terminals[1]["facts"]["native"].is_object());assert_eq!(terminals[1]["facts"]["completed_calls"],0);
    assert_eq!(terminals[0]["instance_id"],terminals[1]["instance_id"]);
    assert!(reports.iter().any(|r|r["facts"]["native"].is_object()&&r["disposition"]=="observation"));
}


#[test]
fn malformed_tool_product_reports_native_decoder_and_original_bytes() {
    use base64::{Engine,engine::general_purpose::STANDARD};
    let directory=tempfile::tempdir().unwrap();let tool=directory.path().join("malformed.py");
    fs::write(&tool,r#"#!/usr/bin/python3
import json,sys
r=json.load(sys.stdin)
if r['operation']=='describe_tools':
 print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(tools=[dict(version=1,name='malformed',description='fixture',parameters=dict(type='object'))]))))
else:
 sys.stdout.buffer.write(b'{"broken":\xff}\n')
"#).unwrap();fs::set_permissions(&tool,fs::Permissions::from_mode(0o700)).unwrap();
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"execute","input":{"calls":[{"id":"external","name":"malformed","arguments":{}}]},"config":{"paths":[tool]}});
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-execute")).arg("invoke").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();let output=child.wait_with_output().unwrap();assert_eq!(output.status.code(),Some(1));
    let product:Value=serde_json::from_slice(&output.stdout).unwrap();assert_eq!(product["result"]["batch"]["results"][0]["failure"]["code"],"tool_response_invalid");
    let frames:Vec<Value>=output.stderr.split(|b|*b==b'\n').filter(|line|!line.is_empty()).map(|line|serde_json::from_slice(line).unwrap()).collect();
    let report=frames.iter().find(|r|r["code"]=="dependency_product_invalid").unwrap();assert_eq!(report["facts"]["validation"]["stage"],"json");assert!(report["facts"]["validation"]["column"].as_u64().unwrap()>0);assert_eq!(report["dependencies"].as_array().unwrap().len(),1);
    let mut actual=Vec::new();for frame in &frames{if frame["report_id"]==report["report_id"]&&frame["record"]=="evidence"{actual.extend(STANDARD.decode(frame["data_base64"].as_str().unwrap()).unwrap());}}
    assert_eq!(actual,b"{\"broken\":\xff}\n");
    let terminal=frames.iter().rev().find(|r|r["disposition"]=="terminal").unwrap();assert!(terminal["causes"].as_array().unwrap().contains(&report["report_id"]));
}

fn host_tool_binary() -> std::path::PathBuf {
    static BINARY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    BINARY.get_or_init(|| {
        if let Some(target)=std::env::var_os("CARGO_TARGET_DIR") {
            let binary=std::path::PathBuf::from(target).join("debug/mrc-tool-host");
            assert!(binary.is_file(),"build Host tool first");return binary;
        }
        let manifest=std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tools/host/Cargo.toml");
        let output=Command::new(env!("CARGO"))
            .args(["build","--locked","--offline","--manifest-path"]).arg(&manifest).output().unwrap();
        assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
        manifest.parent().unwrap().join("target/debug/mrc-tool-host").canonicalize().unwrap()
    }).clone()
}

#[test]
fn host_argument_rejection_is_delivered_and_next_tool_call_runs() {
    let host=host_tool_binary();let exec=exec_binary();
    let d=tempfile::tempdir().unwrap();
    let mut configs=serde_json::Map::new();
    configs.insert(host.to_str().unwrap().into(),json!({"host":{"host_socket_path":"/not-contacted.sock"}}));
    let (status,response)=invoke(json!({"protocol":"mrc-component","version":1,
        "trace_id":"12345678-1234-4234-8234-123456789abc","operation":"execute",
        "input":{"calls":[
            {"id":"missing-selector","name":"activity_inspect","arguments":{}},
            {"id":"continue","name":"exec","arguments":{"command":"printf continued",
                "cwd":d.path(),"timeout_seconds":2,"max_output_bytes":100}}
        ]},"config":{"paths":[host,exec],"tool_config":configs,
            "runtime":{"gate_sockets":{"host":"/not-contacted.sock"}},"timeout_seconds":10}}));
    assert!(status.success(),"{response}");
    assert_eq!(response["result"]["batch"]["status"],"completed","{response}");
    let results=response["result"]["batch"]["results"].as_array().unwrap();
    assert_eq!(results.len(),2);
    assert_eq!(results[0]["status"],"completed");
    assert!(results[0]["failure"].is_null());
    assert_eq!(results[0]["exchange"]["process"]["exit_code"],2);
    let product=&results[0]["response"];
    assert_eq!(product["trace_id"],response["trace_id"]);
    assert_eq!(product["result"]["result_complete"],false);
    assert_eq!(product["result"]["error"]["code"],"invalid_request");
    assert_eq!(product["result"]["error"]["message"],"explicit activity reference required");
    assert_eq!(results[0]["exchange"]["observed_reports"]["terminal_summary"]["outcome"],"rejected");
    assert_eq!(results[1]["response"]["result"]["stdout"]["excerpt"]["encoding"],"utf-8");
    assert_eq!(results[1]["response"]["result"]["stdout"]["excerpt"]["data"],"continued");
}
