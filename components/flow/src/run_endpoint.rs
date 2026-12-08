//! Flow's projection of Run's public JSON protocol; no Run implementation imports.
use mrc_discovery_protocol as protocol;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::{io, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use tokio_util::sync::CancellationToken;
use zeroize::{Zeroize, Zeroizing};

const OUTPUT_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub ssh: Option<protocol::interfaces::ssh::Connection>,
    pub command: PathBuf,
    pub args: Vec<String>,
}
impl Endpoint {
    pub fn validate(&self) -> Result<(), Failure> {
        if !self.command.is_absolute() || self.command.as_os_str().as_encoded_bytes().contains(&0) || self.args.iter().any(|s|s.contains('\0')) {
            return Err(Failure::new("endpoint_invalid", false));
        }
        if let Some(ssh)=&self.ssh { protocol::validation::Validate::validate(ssh).map_err(|_|Failure::new("endpoint_invalid",false))?; }
        Ok(())
    }
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    pub access_token: String,
    pub expires_at: u64,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        self.access_token.zeroize();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: &'static str,
    pub effects_uncertain: bool,
    pub report_refs: Vec<String>,
}
impl Failure {
    fn new(code: &'static str, effects_uncertain: bool) -> Self {
        Self {
            code,
            effects_uncertain, report_refs:Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Final,
    Failed,
    Cancelled,
    Limit,
}

pub struct Reply {
    pub outcome: Outcome,
    pub effects_uncertain: bool,
    pub result: Value,
    pub report_refs: Vec<String>,
}

// Validate the result fields Flow consumes; opaque history/artifact contents
// remain Run's responsibility. Do not reproduce Run's request validation here.
#[cfg(test)]
fn decode(bytes:&[u8],observed:&protocol::observation::ObservedReports,exit:Option<i32>,request_id:Option<&str>,trace:protocol::TraceId)->Result<Reply,Failure> {
    decode_for(bytes,observed,exit,request_id,trace,false)
}
fn decode_for(bytes:&[u8],observed:&protocol::observation::ObservedReports,exit:Option<i32>,request_id:Option<&str>,trace:protocol::TraceId,submission:bool)->Result<Reply,Failure>{
    let invalid=||Failure{code:"run_protocol_failed",effects_uncertain:true,report_refs:observed.report_refs.clone()};
    let owner=if submission&&observed.terminal_summary.as_ref().is_some_and(|t|t.component=="mrc-submit"){"mrc-submit"}else{"mrc-run"};
    let terminal=observed.terminal_for(owner,trace,request_id,exit).map_err(|_|invalid())?;
    let effects_uncertain=terminal.is_some_and(|t|t.settlement.is_some())||exit==Some(3);
    let mut outcome=match terminal.map(|t|t.outcome) {
        None=>Outcome::Final,
        Some(protocol::message::ErrorOutcome::Cancelled) if !effects_uncertain=>Outcome::Cancelled,
        Some(protocol::message::ErrorOutcome::Limit) if !effects_uncertain=>Outcome::Limit,
        _=>Outcome::Failed,
    };
    let report_refs=terminal.map(|t|vec![t.report_id.clone()]).unwrap_or_default();
    if owner=="mrc-submit"&&!bytes.is_empty(){return Err(invalid());}
    if bytes.is_empty() {
        if outcome==Outcome::Final {return Err(invalid());}
        return Ok(Reply {outcome,effects_uncertain,result:Value::Null,report_refs});
    }
    let frame=bytes.strip_suffix(b"\n").ok_or_else(invalid)?;
    if frame.contains(&b'\n')||bytes.len() as u64>OUTPUT_LIMIT {return Err(invalid());}
    let response:protocol::interfaces::run::Product=protocol::codec::decode(frame,OUTPUT_LIMIT as usize).map_err(|_|invalid())?;
    if response.trace_id!=trace||response.request_id.as_deref()!=request_id{return Err(invalid());}
    match &response.result {
        // Exit 0 confirms the exchange, not an answer. Run's handled application
        // outcomes have an incomplete product and no required error record.
        protocol::interfaces::run::ResponseResult::Complete(r) if exit==Some(0) && !r.result_complete=>outcome=Outcome::Failed,
        protocol::interfaces::run::ResponseResult::Complete(r) if r.result_complete!=(outcome==Outcome::Final)=>return Err(invalid()),
        protocol::interfaces::run::ResponseResult::Undeliverable(_) if outcome==Outcome::Final=>return Err(invalid()),
        _=>(),
    }
    let response=serde_json::to_value(response).expect("Run product");
    Ok(Reply {outcome,effects_uncertain,result:response,report_refs})
}

/// One attempt. Cancellation kills/reaps the owned child with bounded waiting;
/// it never claims that descendant or remote effects have been undone.
pub async fn invoke(
    endpoint: &Endpoint,
    request: &Value,
    credentials: &Credentials,
    cancel: &CancellationToken,
) -> Result<Reply, Failure> {
    endpoint.validate()?;
    let trace:protocol::TraceId=serde_json::from_value(request.get("trace_id").cloned().ok_or(Failure::new("run_request_invalid",false))?).map_err(|_|Failure::new("run_request_invalid",false))?;
    let mut request=request.clone();let request_id=mrc_reporting::fresh_id();request["request_id"]=Value::String(request_id.clone());
    let object = request
        .as_object()
        .ok_or(Failure::new("run_request_invalid", false))?;
    let config = object
        .get("config")
        .and_then(Value::as_object)
        .ok_or(Failure::new("run_request_invalid", false))?;
    if config.contains_key("credentials") || credentials.access_token.is_empty() {
        return Err(Failure::new("run_request_invalid", false));
    }
    // Serialize transient credentials directly into the input buffer: no credential
    // field is inserted into the expression value or subsequent operation outputs.
    #[derive(Serialize)]
    struct Snapshot<'a> { #[serde(rename="type")] mode:&'static str, #[serde(flatten)] value:&'a Credentials }
    #[derive(Serialize)]
    struct Config<'a> {
        #[serde(flatten)]
        values: &'a serde_json::Map<String, Value>,
        credentials: Snapshot<'a>,
    }
    let mut input = Zeroizing::new(Vec::new());
    {
        use serde::ser::SerializeMap;
        let mut serializer = serde_json::Serializer::new(&mut *input);
        let mut map = serializer
            .serialize_map(Some(object.len()))
            .map_err(|_| Failure::new("run_request_invalid", false))?;
        for (key, value) in object {
            if key == "config" {
                map.serialize_entry(
                    key,
                    &Config {
                        values: config,
                        credentials:Snapshot{mode:"snapshot",value:credentials},
                    },
                )
                .map_err(|_| Failure::new("run_request_invalid", false))?;
            } else {
                map.serialize_entry(key, value)
                    .map_err(|_| Failure::new("run_request_invalid", false))?;
            }
        }
        map.end()
            .map_err(|_| Failure::new("run_request_invalid", false))?;
    }
    input.push(b'\n');
    exchange(endpoint, input, trace, request_id, cancel,false).await
}
/// Submit owns preparation and execs Run; Flow owns the required stdout exchange.
pub async fn invoke_submission(endpoint:&Endpoint,request:&Value,cancel:&CancellationToken)->Result<Reply,Failure>{
    endpoint.validate()?;
    let trace=serde_json::from_value(request["trace_id"].clone()).map_err(|_|Failure::new("run_request_invalid",false))?;
    let request_id=mrc_reporting::fresh_id();
    let mut request=request.clone();request["request_id"]=Value::String(request_id.clone());
    request["result_delivery"]=Value::String("stdout".into());
    let mut input=Zeroizing::new(serde_json::to_vec(&request).map_err(|_|Failure::new("run_request_invalid",false))?);input.push(b'\n');
    exchange(endpoint,input,trace,request_id,cancel,true).await
}
async fn exchange(endpoint:&Endpoint,input:Zeroizing<Vec<u8>>,trace:protocol::TraceId,request_id:String,cancel:&CancellationToken,submission:bool)->Result<Reply,Failure>{
    if cancel.is_cancelled() {
        return Err(Failure::new("cancelled", false));
    }
    let mut observer=mrc_invocation::observation::for_request("mrc-flow",env!("CARGO_PKG_VERSION"),protocol::error_store::Expected {
        component:if submission{None}else{Some("mrc-run".into())},executable:Some(endpoint.command.display().to_string()),trace_id:Some(trace),request_id:Some(request_id.clone()),operation:Some("run".into()),
    },endpoint.ssh.is_some()).map_err(|error|{
        let context=mrc_reporting::Reporter::new("mrc-flow",env!("CARGO_PKG_VERSION")).context(Some(trace),None,None);
        let mut failure=Failure::new("endpoint_io_failed",false);
        if let Ok(report)=context.error("observer_configuration_failed","Observation configuration failed",mrc_reporting::io_facts(&error),None,false){failure.report_refs.push(report.id().into());}failure
    })?;
    let command=match mrc_invocation::command(&endpoint.command,&endpoint.args,endpoint.ssh.as_ref(),None){Ok(c)=>c,Err(error)=>{
        let mut failure=Failure::new("endpoint_invalid",false);
        if let Ok(id)=observer.native_failure("endpoint_invalid","Run command could not be constructed",&io::Error::new(io::ErrorKind::InvalidInput,error),Default::default()){failure.report_refs.push(id);}
        let _=observer.finish_async(true,serde_json::json!({"spawned":false})).await;return Err(failure);
    }};
    let mut child=match Command::from(command).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn(){Ok(c)=>c,Err(error)=>{
        let mut failure=Failure::new("endpoint_spawn_failed",false);
        if let Ok(id)=observer.native_failure("endpoint_spawn_failed","Run could not be started",&error,Default::default()){failure.report_refs.push(id);}
        let _=observer.finish_async(true,serde_json::json!({"spawned":false})).await;return Err(failure);
    }};
    let mut stdin=child.stdin.take().expect("piped stdin");let stdout=child.stdout.take().expect("piped stdout");
    let mut stderr=child.stderr.take().expect("piped stderr");let mut eof=false;let mut bytes=Zeroizing::new(Vec::new());
    // Child status and pipe settlement are separate facts. A descendant may
    // retain a pipe after the launcher exits; that must not strand Flow forever.
    let result={
        let pipes=async {
            tokio::try_join!(async {stdin.write_all(&input).await?;drop(stdin);Ok::<_,io::Error>(())},async {
                stdout.take(OUTPUT_LIMIT+1).read_to_end(&mut bytes).await?;
                if bytes.len() as u64>OUTPUT_LIMIT{return Err(io::Error::other("Run product exceeds output limit"));}Ok(())
            },observer.drain(&mut stderr,&mut eof)).map(|_|())
        };
        tokio::pin!(pipes);
        let cancelled=||io::Error::new(io::ErrorKind::Interrupted,"Run exchange cancelled");
        let timed_out=||io::Error::new(io::ErrorKind::TimedOut,"Run process/pipe settlement deadline expired");
        tokio::select!{biased;
            status=child.wait()=>match status{
                Err(e)=>Err(e),Ok(status)=>tokio::select!{
                    r=&mut pipes=>r.map(|_|status),
                    _=tokio::time::sleep(Duration::from_secs(5))=>Err(timed_out()),
                    _=cancel.cancelled()=>Err(cancelled()),
                }
            },
            result=&mut pipes=>match result{
                Err(e)=>Err(e),Ok(())=>tokio::select!{
                    status=child.wait()=>status,
                    _=tokio::time::sleep(Duration::from_secs(5))=>Err(timed_out()),
                    _=cancel.cancelled()=>Err(cancelled()),
                }
            },
            _=cancel.cancelled()=>Err(cancelled()),
        }
    };
    match result {
        Ok(status)=>{
            let observed=observer.finish_async(eof,serde_json::json!({"exit_code":status.code(),"settled":true})).await.map_err(|_|Failure::new("endpoint_io_failed",true))?;
            if mrc_invocation::transport_lost(endpoint.ssh.as_ref(),status.code()){return Err(Failure::new("endpoint_io_failed",true));}
            decode_for(&bytes,&observed,status.code(),Some(&request_id),trace,submission)
        },
        Err(error)=>{
            let cancelled=cancel.is_cancelled();let mut failure=Failure::new(if cancelled{"cancelled"}else{"endpoint_io_failed"},true);
            if !cancelled {if let Ok(id)=observer.native_failure("endpoint_io_failed","Run exchange failed",&error,Default::default()){failure.report_refs.push(id);}}
            let cleanup=cleanup(&mut child).await;
            if let Err(error)=&cleanup {if let Ok(id)=observer.native_failure("endpoint_cleanup_failed","Run cleanup could not be confirmed",error,Default::default()){failure.report_refs.push(id);}}
            // Retain the stderr pipe until emitted evidence drains or cleanup's bound expires.
            match tokio::time::timeout(Duration::from_secs(1),observer.drain(&mut stderr,&mut eof)).await {
                Ok(Ok(()))=>{},Ok(Err(error))=>{if let Ok(id)=observer.native_failure("endpoint_io_failed","Run stderr read failed",&error,Default::default()){failure.report_refs.push(id);}},
                Err(error)=>{if let Ok(id)=observer.native_failure("endpoint_io_failed","Run stderr EOF unconfirmed",&io::Error::new(io::ErrorKind::TimedOut,error),Default::default()){failure.report_refs.push(id);}},
            }
            observer.mark_abnormal();let _=observer.finish_async(eof,serde_json::json!({"cleanup_confirmed":cleanup.is_ok(),"remote_settlement":"unconfirmed"})).await;
            Err(failure)
        },
    }
}

async fn cleanup(child:&mut tokio::process::Child)->io::Result<()> {
    // A completed/reaped child needs no further signal. Do not hide wait errors.
    if child.try_wait()?.is_some() {return Ok(());}
    let kill=child.start_kill();
    let reap=tokio::time::timeout(Duration::from_secs(1),child.wait()).await
        .map_err(|_|io::Error::other("Run launcher reap deadline"))?;
    kill?;
    reap?;
    Ok(())
}

#[cfg(test)]
mod response_bound_tests {
    use super::*;use serde_json::json;

    fn observed(raw:&[u8])->protocol::observation::ObservedReports {
        use mrc_invocation::observation::{Observation,RetentionSelection};
        let context=mrc_reporting::Reporter::new("test-owner","1").context(None,None,None);
        let mut observer=Observation::begin(protocol::error_store::Descriptor {observer:protocol::error_store::Emitter {component:"test-owner".into(),instance_id:mrc_reporting::instance_id().into()},boundary_kind:protocol::error_store::BoundaryKind::MrcProcess,expected:protocol::error_store::Expected{component:Some("mrc-run".into()),executable:None,trace_id:None,request_id:None,operation:None},source_exclusions:vec![]},RetentionSelection::disabled(),context);
        observer.stderr_bytes(raw);observer.finish(true,json!({}))
    }

    #[test]
    fn bounded_overflow_preserves_failure_and_uncertainty() {
        for uncertain in [false,true] {
            let v=json!({"trace_id":"12345678-1234-4234-8234-123456789abc","protocol":"mrc-component","version":1,"result":{"result_complete":false,"run_id":"0".repeat(32),"turns":2,"tool_calls_completed":3,"history_complete":false}});
            let mut record=json!({"trace_id":"12345678-1234-4234-8234-123456789abc","timestamp_ms":1,"protocol":"mrc-message","version":2,"record":"report","report_id":"00000000-0000-4000-8000-000000000001","instance_id":"00000000-0000-4000-8000-000000000002","component_version":"1","facts_version":1,"facts":{},"disposition":"terminal","component":"mrc-run","level":"error","outcome":if uncertain{"failed"}else{"limit"},"code":"response_limit","message":"Result exceeds bound"});
            if uncertain {record["settlement"]=json!("uncertain");}
            let reply=decode(format!("{v}\n").as_bytes(),&observed(format!("{record}\n").as_bytes()),Some(1),None,"12345678-1234-4234-8234-123456789abc".parse().unwrap()).unwrap();
            assert_eq!(reply.effects_uncertain,uncertain);assert_ne!(reply.outcome,Outcome::Final);
            assert!(decode(format!("{v}\n").as_bytes(),&observed(&[]),Some(0),None,"12345678-1234-4234-8234-123456789abc".parse().unwrap()).is_err());
        }
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;
    #[tokio::test]
    async fn cleanup_reaps_the_launcher_and_is_safe_after_reap() {
        let mut child=Command::new("/bin/sleep").arg("30").kill_on_drop(true).spawn().unwrap();
        cleanup(&mut child).await.unwrap();
        assert!(!child.try_wait().unwrap().unwrap().success());
        cleanup(&mut child).await.unwrap();
    }
    #[tokio::test]
    async fn lost_child_ownership_is_a_cleanup_error_not_a_silent_success() {
        let mut child=Command::new("/bin/true").spawn().unwrap();
        let pid=child.id().unwrap();
        let mut status=0;
        // Simulate an external reaper. Do not poll Tokio's owned wait first.
        loop {
            let result=unsafe{libc::waitpid(pid as i32,&mut status,0)};
            if result==pid as i32 {break;}
            assert_eq!(io::Error::last_os_error().kind(),io::ErrorKind::Interrupted);
        }
        assert!(cleanup(&mut child).await.is_err());
    }
}

#[cfg(test)]mod preparation_failure_tests{
 use super::*;use serde_json::json;
 #[test]fn submit_failure_before_exec_keeps_certainty_and_primary_reference(){
  let trace="12345678-1234-4234-8234-123456789abc".parse().unwrap();
  let report="00000000-0000-4000-8000-000000000001";
  let observed=protocol::observation::ObservedReports{observation_ref:protocol::report::ObservationRef{observation_id:"00000000-0000-4000-8000-000000000002".into(),component:None,request_id:None},report_refs:vec![report.into()],terminal_summary:Some(protocol::observation::TerminalSummary{report_id:report.into(),instance_id:"00000000-0000-4000-8000-000000000003".into(),component:"mrc-submit".into(),trace_id:Some(trace),request_id:Some("attempt".into()),code:"input_invalid".into(),outcome:protocol::message::ErrorOutcome::Rejected,settlement:None}),reporting_state:protocol::observation::ReportingState::Valid,retention_state:protocol::observation::RetentionState::Disabled,observed_bytes:100,acknowledged_bytes:0};
  let reply=decode_for(b"",&observed,Some(2),Some("attempt"),trace,true).unwrap();
  assert_eq!(reply.outcome,Outcome::Failed);assert!(!reply.effects_uncertain);assert_eq!(reply.report_refs,vec![report.to_owned()]);
  let failure=decode_for(b"",&observed,Some(2),Some("wrong"),trace,true).err().unwrap();assert!(failure.effects_uncertain);assert_eq!(failure.report_refs,vec![report.to_owned()]);
  assert!(decode_for(b"",&observed,Some(2),Some("attempt"),trace,false).is_err());
  assert!(decode_for(format!("{}\n",json!({"result":{}})).as_bytes(),&observed,Some(2),Some("attempt"),trace,true).is_err());
 }
}

#[cfg(test)]mod pipe_settlement_tests{
 use super::*;use serde_json::json;
 #[tokio::test]async fn exited_launcher_with_inherited_pipes_returns_uncertain_failure(){
  let dir=std::env::temp_dir().join(format!("flow-pipe-{}",uuid::Uuid::new_v4()));std::fs::create_dir(&dir).unwrap();let script=dir.join("hold.py");let pidfile=dir.join("child.pid");
  std::fs::write(&script,"import os,sys,time\nsys.stdin.readline()\npid=os.fork()\nif pid==0:\n time.sleep(30)\n os._exit(0)\nopen(sys.argv[1],'w').write(str(pid))\nos._exit(0)\n").unwrap();
  let endpoint=Endpoint{command:"/usr/bin/python3".into(),args:vec![script.display().to_string(),pidfile.display().to_string()],ssh:None};
  let start=std::time::Instant::now();
  let result=invoke_submission(&endpoint,&json!({"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"run","input":{},"config":{}}),&CancellationToken::new()).await;
  let pid:i32=std::fs::read_to_string(&pidfile).unwrap().parse().unwrap();unsafe{libc::kill(pid,libc::SIGKILL);}
  assert!(start.elapsed()<Duration::from_secs(9));assert!(result.err().unwrap().effects_uncertain);std::fs::remove_dir_all(dir).unwrap();
 }
}
