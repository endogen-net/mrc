//! Real Flow executable boundary: no Host, Queue, or saved configuration changes.
use mrc_discovery_protocol as wire;
use mrc_discovery_protocol as error_test_wire;
use serde_json::{Value,json};
use std::{io::Write,os::unix::fs::PermissionsExt,process::{Command,Output,Stdio}};
use wire::validation::Validate;
#[path="../../../tests/verification/test-support/reports.rs"]
#[allow(dead_code)] mod reports;

const TRACE:&str="12345678-1234-4234-8234-123456789abc";
const CAUSE:&str="22345678-1234-4234-8234-123456789abc";
fn request()->Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"flow-tool-test",
        "operation":"flow_status","input":{"id":TRACE},"config":{}})
}
fn invoke(request:&Value)->Output {
    let mut child=Command::new(env!("CARGO_BIN_EXE_mrc-flow")).arg("invoke")
        .env_remove("MRC_ERROR_SOCKET").env_remove("MRC_ERROR_UPSTREAM")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(),"{request}").unwrap();
    child.wait_with_output().unwrap()
}
fn product(output:&Output,request:&Value,exit:i32)->Value {
    assert_eq!(output.status.code(),Some(exit),"{}",String::from_utf8_lossy(&output.stderr));
    let p:wire::component::Product<Value>=wire::codec::decode_detailed(&output.stdout,1024*1024).unwrap();
    assert_eq!(p.trace_id.to_string(),request["trace_id"].as_str().unwrap());
    assert_eq!(p.request_id.as_deref(),request["request_id"].as_str());
    assert_eq!(p.result["result_complete"],false);
    let _:mrc_wire_automation::flow::FailureResult=serde_json::from_value(p.result.clone()).unwrap();
    p.result
}
#[test]
fn rejected_input_and_configuration_return_correlated_products() {
    let mut bad_input=request();
    bad_input["input"]=json!({"unexpected":true});
    for r in [bad_input,request()] {
        let o=invoke(&r);
        let result=product(&o,&r,2);
        assert_eq!(result["error"]["code"],"invalid_request");
        let terminal=reports::terminal(&o.stderr).unwrap();
        assert_eq!(terminal["trace_id"],r["trace_id"]);
        assert_eq!(terminal["request_id"],r["request_id"]);
        assert_eq!(terminal["code"],"invalid_request");
        assert_eq!(terminal["outcome"],"rejected");
        assert!(terminal.get("settlement").is_none());
        assert_eq!(result["report_id"],terminal["report_id"]);
    }
    // A subsequent ordinary discovery is not poisoned by a rejected operation.
    let mut r=request();r["operation"]=json!("describe_tools");r["input"]=json!({});
    let o=invoke(&r);assert!(o.status.success());
    let p:Value=serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(p["result"]["tools"].as_array().unwrap().len(),7);
}
#[test]
fn malformed_envelopes_do_not_establish_correlation() {
    let mut r=request();r["unexpected"]=json!(true);
    let o=invoke(&r);assert_eq!(o.status.code(),Some(2));assert!(o.stdout.is_empty());
    let terminal=reports::terminal(&o.stderr).unwrap();
    assert!(terminal.get("trace_id").is_none());assert!(terminal.get("request_id").is_none());
}

struct Fixture(std::path::PathBuf);
impl Fixture {
    fn new()->Self {
        let path=std::env::temp_dir().join(format!("mrc-flow-boundary-{}",uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();Self(path)
    }
    fn config(&self,mode:&str)->Value {
        let helper=self.0.join("invoke");
        let script=format!("#!/usr/bin/python3\nMODE={mode:?}\n");
        std::fs::write(&helper,script+HELPER).unwrap();
        std::fs::set_permissions(&helper,std::fs::Permissions::from_mode(0o700)).unwrap();
        let example:Value=serde_json::from_str(include_str!("../examples/tools.json")).unwrap();
        let mut config=example["tool_config"]["/usr/local/bin/mrc-flow"].clone();
        config["flow"]["database_path"]=json!(self.0.join("unused.sqlite"));
        config["runtime_gate"]=json!({"adapter_binary":helper,"socket_path":"/tmp/unused-flow-gate.sock"});
        let typed:mrc_wire_automation::flow::ToolConfig=serde_json::from_value(config.clone()).unwrap();typed.validate().unwrap();config
    }
}
impl Drop for Fixture {fn drop(&mut self){std::fs::remove_dir_all(&self.0).unwrap();}}

// A deterministic helper supplies actual Gate protocol and terminal reports.
const HELPER:&str=r#"import json,sys
r=json.load(sys.stdin);c=r['call'];q=c['request']
cause='22345678-1234-4234-8234-123456789abc'
instance='32345678-1234-4234-8234-123456789abc'
if MODE=='helper':
    print(json.dumps(dict(protocol='mrc-message',version=2,record='report',report_id=cause,instance_id=instance,
        component='mrc-runtime-invoke',component_version='test',trace_id=q['trace_id'],request_id=c['id'],
        operation='invoke',level='error',disposition='terminal',code='runtime_gate_unavailable',
        message='Fixture connection refused',timestamp_ms=1,facts_version=1,facts={},outcome='failed',settlement='uncertain')),file=sys.stderr)
    sys.exit(1)
reply=dict(protocol='mrc-runtime-gate',version=3,id=c['id'],stdout_base64='',
    process=dict(started=True,settled=True,exit_code=2,signal=None,stdout_eof=True,stderr_eof=True),failure=None)
if MODE=='gate':
    reply['process']=dict(started=False,settled=False,exit_code=None,signal=None,stdout_eof=False,stderr_eof=False)
    reply['failure']=dict(code='target_not_found',effects_uncertain=False,report_id=cause)
else:
    reply['observed_reports']=dict(observation_ref=dict(observation_id=instance),report_refs=[cause],
        reporting_state='valid',retention_state='disabled',observed_bytes=0,acknowledged_bytes=0,
        terminal_summary=dict(report_id=cause,instance_id=instance,component='mrc-flow',trace_id=q['trace_id'],
            request_id=q['request_id'],code='invalid_request',outcome='rejected'))
if MODE=='separate_terminal':
    reply['observed_reports']['report_refs']=['42345678-1234-4234-8234-123456789abc']
if MODE in ('component_detail','uncorrelated_detail'):
    import base64
    reply['process']['exit_code']=1
    reply['observed_reports']['terminal_summary']['code']='execution_failed'
    reply['observed_reports']['terminal_summary']['outcome']='failed'
    p=dict(protocol='mrc-component',version=1,trace_id=q['trace_id'],request_id=q['request_id'],
        result=dict(result_complete=False,report_id=cause,error=dict(code='execution_failed',message='unsupported Flow store: format=1; expected format=4')))
    if MODE=='uncorrelated_detail': p['request_id']='wrong-request'
    reply['stdout_base64']=base64.b64encode((json.dumps(p)+'\n').encode()).decode()
print(json.dumps(reply))
"#;
#[test]
fn downstream_codes_reports_and_uncertainty_remain_structured() {
    for (mode,code,uncertain) in [("helper","runtime_gate_unavailable",true),("gate","target_not_found",false),("component","invalid_request",false)] {
        let fixture=Fixture::new();let mut r=request();r["config"]=fixture.config(mode);
        let o=invoke(&r);let result=product(&o,&r,1);
        let terminal=reports::terminal(&o.stderr).unwrap();
        assert_eq!(terminal["facts"]["boundary_code"],code);
        assert_eq!(terminal["facts"]["primary_report_refs"],json!([CAUSE]));
        assert!(terminal["causes"].as_array().unwrap().iter().any(|id|id==CAUSE));
        assert_eq!(terminal.get("settlement").is_some(),uncertain);
        assert_eq!(result["report_id"],terminal["report_id"]);
        assert!(!fixture.0.join("unused.sqlite").exists());
    }
}
#[test]
fn terminal_outside_observed_refs_is_preserved() {
    let fixture=Fixture::new();
    let mut request=request();
    request["config"]=fixture.config("separate_terminal");
    let output=invoke(&request);
    product(&output,&request,1);
    let terminal=reports::terminal(&output.stderr).unwrap();
    assert_eq!(terminal["facts"]["primary_report_refs"],json!(["42345678-1234-4234-8234-123456789abc",CAUSE]));
}

#[test]
fn missing_helper_retains_native_spawn_cause_without_effect_uncertainty() {
    let fixture=Fixture::new();let mut r=request();r["config"]=fixture.config("gate");
    std::fs::remove_file(fixture.0.join("invoke")).unwrap();
    let o=invoke(&r);product(&o,&r,1);
    let terminal=reports::terminal(&o.stderr).unwrap();
    assert_eq!(terminal["facts"]["boundary_code"],"dependency_spawn_failed");
    assert!(terminal.get("settlement").is_none());
    assert!(!terminal["causes"].as_array().unwrap().is_empty());
    assert!(String::from_utf8_lossy(&o.stderr).contains("dependency_spawn_failed"));
}

#[test]
fn incompatible_store_has_public_detail_and_no_effect_uncertainty() {
    let fixture=Fixture::new();let config=fixture.config("gate");
    let path=fixture.0.join("unused.sqlite");
    let db=rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA application_id=1297236806; PRAGMA user_version=1; CREATE TABLE sentinel(value TEXT); INSERT INTO sentinel VALUES('preserve');").unwrap();
    drop(db);
    let original=std::fs::read(&path).unwrap();
    let mut r=request();r["operation"]=json!("flow_list");r["input"]=json!({"queue_id":"test"});r["config"]=config["flow"].clone();
    let o=invoke(&r);let result=product(&o,&r,1);
    assert_eq!(result["error"]["code"],"execution_failed");
    let message=result["error"]["message"].as_str().unwrap();
    assert!(message.contains("format=1"));assert!(message.contains("format=4"));
    let terminal=reports::terminal(&o.stderr).unwrap();
    assert!(terminal.get("settlement").is_none());
    assert_eq!(std::fs::read(&path).unwrap(),original,"rejection must not migrate or reset storage");
}

#[test]
fn gate_preserves_only_correlated_public_failure_detail() {
    for (mode,expected) in [("component_detail",true),("uncorrelated_detail",false)] {
        let fixture=Fixture::new();let mut r=request();r["config"]=fixture.config(mode);
        let o=invoke(&r);let result=product(&o,&r,1);
        assert_eq!(result.get("error").is_some(),expected,"stdout={} stderr={}",String::from_utf8_lossy(&o.stdout),String::from_utf8_lossy(&o.stderr));
        if expected {assert_eq!(result["error"]["message"],"unsupported Flow store: format=1; expected format=4");}
        let terminal=reports::terminal(&o.stderr).unwrap();
        assert!(terminal.get("settlement").is_none());
        assert!(terminal["causes"].as_array().unwrap().iter().any(|id|id==CAUSE));
    }
}
