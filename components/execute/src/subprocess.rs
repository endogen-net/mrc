//! One-shot tool process owner. Capture at the pipe boundary, then normalize elsewhere.
use crate::{contract::*, capture::write_new};
use base64::{Engine, engine::general_purpose::STANDARD};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{
    fs::File, io::Write, os::unix::process::ExitStatusExt, path::Path, process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use tokio_util::sync::CancellationToken;
fn native(context:&mrc_reporting::Context,reference:Option<&protocol::report::ObservationRef>,phase:&str,error:&std::io::Error){
 let mut facts=mrc_reporting::io_facts(error);facts.insert("phase".into(),phase.into());
 if let Ok(mut header)=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"subprocess_io_failed","Tool process boundary failed",facts){header.dependencies=reference.map(|r|vec![r.clone()]);let _=context.emit(header);}
}
fn signal(context:&mrc_reporting::Context,reference:&protocol::report::ObservationRef,pid:Pid,signal:Signal){
 if let Err(error)=killpg(pid,signal){if error!=nix::errno::Errno::ESRCH{native(context,Some(reference),"signal_group",&std::io::Error::from_raw_os_error(error as i32));}}
}
struct Stream<R> {
    reader: R,
    context:mrc_reporting::Context,reference:protocol::report::ObservationRef,
    bytes: Vec<u8>,
    file: Option<File>,
    limit: usize,
    truncated: bool,
    eof: bool,
    read_failed: bool,
    errors: Vec<String>,
}
impl<R: AsyncRead + Unpin> Stream<R> {
    async fn drain(&mut self, report: bool) -> Result<(), &'static str> {
        let mut buf = [0u8; 8192];
        loop {
            if self.eof || self.read_failed {
                return Ok(());
            }
            let n = match self.reader.read(&mut buf).await {
                Ok(n) => n,
                Err(error) => {
                    native(&self.context,Some(&self.reference),"read_stdout",&error);self.read_failed = true;
                    return Err("subprocess_read_failed");
                }
            };
            if n == 0 {
                self.eof = true;
                return Ok(());
            }
            let keep = n.min(self.limit.saturating_sub(self.bytes.len()));
            self.bytes.extend_from_slice(&buf[..keep]);
            let mut failure = None;
            if let Some(f) = &mut self.file
                && let Err(error)=f.write_all(&buf[..n])
            {
                native(&self.context,Some(&self.reference),"persist_stdout_capture",&error);
                self.errors.push("stream persistence failed; retained file may be partial".into());
                self.file = None;
                failure = Some("evidence_capture_failed");
            }
            if keep < n {
                let first = !self.truncated;
                self.truncated = true;
                if first {
                    failure = Some("subprocess_output_limit");
                }
            }
            if report && let Some(code) = failure {
                return Err(code);
            }
        }
    }
}
struct ObservedStderr<R>{reader:R,observation:mrc_invocation::observation::Observation,eof:bool,read_failed:bool}
impl<R:AsyncRead+Unpin> ObservedStderr<R>{
    async fn drain(&mut self,_report:bool)->Result<(),&'static str>{
        if self.read_failed{return Ok(());}
        match self.observation.drain(&mut self.reader,&mut self.eof).await {
            Ok(())=>Ok(()),Err(_) if self.observation.retention_failed()=>Err("output_delivery_failed"),Err(e)=>{self.read_failed=true;let _=self.observation.native_failure("subprocess_read_failed","Tool stderr read failed",&e,Default::default());Err("subprocess_read_failed")},
        }
    }
}
// A forced termination request does not guarantee that the OS can reap the child.
// Bound every final wait; the caller records an absent status as uncertain settlement.
const FINAL_WAIT_TIMEOUT: Duration = Duration::from_secs(3);
// This begins only after the direct producer exits, never while work is active.
const POST_EXIT_DRAIN: Duration = Duration::from_secs(2);
async fn observe_exit(pid: Pid) -> std::io::Result<()> {
    loop {
        let mut info:libc::siginfo_t=unsafe{std::mem::zeroed()};
        if unsafe{libc::waitid(libc::P_PID,pid.as_raw() as u32,&mut info,libc::WEXITED|libc::WNOHANG|libc::WNOWAIT)}<0 {
            return Err(std::io::Error::last_os_error());
        }
        if unsafe{info.si_pid()}!=0 {return Ok(());}
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
async fn final_wait(
    wait: impl std::future::Future<Output = std::io::Result<std::process::ExitStatus>>,
    timeout: Duration,
) -> std::io::Result<std::process::ExitStatus> {
    tokio::time::timeout(timeout,wait).await.map_err(|error|std::io::Error::new(std::io::ErrorKind::TimedOut,error))?
}

pub(crate) fn persist(exchange: &mut Exchange) {
    let Some(evidence) = &exchange.evidence else {
        return;
    };
    let bytes = serde_json::to_vec_pretty(exchange).expect("exchange serialization");
    if let Err(error)=write_new(&evidence.metadata,&bytes){
        let request=STANDARD.decode(&exchange.request_base64).ok().and_then(|bytes|serde_json::from_slice::<serde_json::Value>(&bytes).ok()).unwrap_or_default();
        let context=mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(request["trace_id"].as_str().and_then(|s|s.parse().ok()),None,None);
        native(&context,exchange.observed_reports.as_ref().map(|r|&r.observation_ref),"persist_process_metadata",&error);
        exchange
            .evidence
            .as_mut()
            .expect("capture enabled")
            .errors
            .push("process metadata persistence failed".into());
        if exchange.failure.is_none() {
            exchange.failure = Some(Failure::uncertain("evidence_capture_failed"));
        }
    }
}
pub(crate) async fn invoke(
    path: &Path,
    args: &[&str],
    input: Vec<u8>,
    directory: Option<&Path>,
    timeout: Duration,
    limit: usize,
    cancel: &CancellationToken,
) -> Exchange {
    let evidence = directory.map(|directory| Evidence {
        directory: directory.into(),
        request: directory.join("request.json"),
        stdout: directory.join("protocol.stdout"),
        metadata: directory.join("process.json"),
        errors: vec![],
    });
    // Invocation config is transient, not retained interaction content. The exact
    // actual input/correlation remains evidence; omitted config cannot be replayed.
    let retained_input=serde_json::from_slice::<serde_json::Value>(&input).ok().map(|mut value| {
        value.as_object_mut().expect("owned request").remove("config");
        value["config_omitted"]=serde_json::json!(true);
        serde_json::to_vec(&value).expect("evidence serialization")
    }).unwrap_or_else(||input.clone());
    let mut exchange = Exchange {
        executable: path.into(),
        arguments: args.iter().map(|s| (*s).into()).collect(),
        request_base64: STANDARD.encode(&retained_input),
        stdout_base64: String::new(),
        observed_reports: None,
        stdout_truncated: false,
        process: Process::default(),
        evidence,
        failure: None,
    };
    let expected_input:serde_json::Value=serde_json::from_slice(&input).unwrap_or(serde_json::Value::Null);
    let expected=protocol::error_store::Expected{component:None,trace_id:expected_input.get("trace_id").and_then(|v|serde_json::from_value(v.clone()).ok()),request_id:expected_input.get("request_id").and_then(|v|v.as_str()).map(str::to_owned),operation:expected_input.get("operation").and_then(|v|v.as_str()).map(str::to_owned),executable:Some(path.to_string_lossy().into())};
    let tool_trace = expected.trace_id;
    let mut observation=match mrc_invocation::observation::for_request("mrc-execute",env!("CARGO_PKG_VERSION"),expected,false){
        Ok(o)=>o,Err(e)=>{
            let c=mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(None,None,None);
            let _=c.error("retention_configuration_invalid","Invalid selected error retention",mrc_reporting::io_facts(&e),None,false);
            exchange.failure=Some(Failure::new("input_invalid"));return exchange;
        },
    };
    let context=mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(tool_trace,None,None);
    let reference=observation.reference();
    // Ordinary Artifact capture keeps required input/output products. Error bytes
    // belong only to the common observer and optional Error store.
    let setup=(||->std::io::Result<Option<File>>{
        let Some(evidence)=&exchange.evidence else{return Ok(None);};
        let request=if args==["--describe"]{serde_json::to_vec(&serde_json::json!({"executable":path,"arguments":args}))?}else{retained_input.clone()};
        write_new(&evidence.request,&request)?;
        Ok(Some(std::fs::OpenOptions::new().write(true).create_new(true).open(&evidence.stdout)?))
    })();
    let out_file=match setup{Ok(file)=>file,Err(e)=>{
        let _=observation.native_failure("evidence_capture_failed","Required ordinary capture could not be created",&e,Default::default());
        exchange.failure=Some(Failure::new("evidence_capture_failed"));
        exchange.observed_reports=observation.finish_async(false,serde_json::json!({"started":false})).await.ok();return exchange;
    }};
    if cancel.is_cancelled() {
        exchange.failure = Some(Failure::new("cancelled"));
        exchange.observed_reports=observation.finish_async(false,serde_json::json!({"started":false})).await.ok();
        return exchange;
    }
    let mut child = match Command::new(path)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _=observation.native_failure("subprocess_spawn_failed","Tool process could not start",&error,Default::default());
            exchange.observed_reports=observation.finish_async(false,serde_json::json!({"started":false})).await.ok();
            exchange.failure = Some(Failure::new("subprocess_spawn_failed"));
            return exchange;
        }
    };
    exchange.process.pid = child.id();
    let pgid = Pid::from_raw(child.id().expect("spawned child id") as i32);
    let stdin = child.stdin.take().expect("piped stdin");
    let mut out = Stream {
        context:context.clone(),reference:reference.clone(),
        reader: child.stdout.take().expect("piped stdout"),
        bytes: vec![],
        file: out_file,
        limit,
        truncated: false,
        eof: false,
        read_failed: false,
        errors: vec![],
    };
    let mut err=ObservedStderr{reader:child.stderr.take().expect("piped stderr"),observation,eof:false,read_failed:false};
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let pipes = async {
        tokio::try_join!(
            async {
                let mut stdin = stdin;
                let result = stdin.write_all(&input).await;
                // ChildStdin::shutdown is not an EOF contract: close the actual writer.
                // Owning it in this future also closes it if pipe handling is interrupted.
                drop(stdin);
                result.map_err(|error|{native(&context,Some(&reference),"write_stdin",&error);"subprocess_write_failed"})
            },
            out.drain(true),
            err.drain(true)
        )
        .map(|_| ())
    };
    let mut identity_owned=true;
    let pipe_result = {
        tokio::pin!(pipes);
        tokio::select! {
            r=&mut pipes=>r,
            exited=observe_exit(pgid)=>match exited {
                Ok(())=>tokio::select! {
                    r=&mut pipes=>r,
                    _=tokio::time::sleep(POST_EXIT_DRAIN)=>Err("subprocess_post_exit_drain_uncertain"),
                    _=cancel.cancelled()=>Err("cancelled"),
                    _=&mut deadline, if !timeout.is_zero()=>Err("subprocess_timeout"),
                },
                Err(error)=>{identity_owned=false;native(&context,Some(&reference),"observe_exit",&error);Err("subprocess_wait_failed")},
            },
            _=cancel.cancelled()=>Err("cancelled"),
            _=&mut deadline, if !timeout.is_zero()=>Err("subprocess_timeout"),
        }
    };
    // Exit observation is concurrent, but reaping is not. Keep the leader pinned
    // until every group signal has been issued; failed observation revokes signalling.
    let status = if let Err(code) = pipe_result {
        exchange.failure = Some(Failure::uncertain(code));
        if identity_owned {signal(&context,&reference,pgid,Signal::SIGTERM);}
        let grace = tokio::time::Instant::now() + Duration::from_secs(3);
        let drained = tokio::time::timeout_at(grace, async {
            tokio::join!(out.drain(false), err.drain(false))
        })
        .await;
        if drained.is_err() {
            if identity_owned {signal(&context,&reference,pgid,Signal::SIGKILL);}
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(out.drain(false), err.drain(false))
            })
            .await;
        }
        // EOF may precede exit by a few instructions. Give the cooperating
        // tool the rest of the same TERM grace to exit with its receipt intact.
        // WNOWAIT keeps the group identity pinned for final cleanup.
        if code == "cancelled" && drained.is_ok() && identity_owned
            && let Ok(Err(error)) = tokio::time::timeout_at(grace, observe_exit(pgid)).await
        {
            identity_owned = false;
            native(&context, Some(&reference), "observe_cancel_exit", &error);
        }
        // Pipes may close without the initial process exiting. Escalation precedes wait.
        // TERM grace above drains output; always stop the still-unreaped group before reaping.
        if identity_owned {signal(&context,&reference,pgid,Signal::SIGKILL);}
        final_wait(child.wait(),FINAL_WAIT_TIMEOUT).await.map_err(|error|native(&context,Some(&reference),"final_wait",&error)).ok()
    } else {
        let waited = tokio::select! {
            r=child.wait()=>Some(r),
            _=cancel.cancelled()=>None,
            _=&mut deadline, if !timeout.is_zero()=>None,
        };
        match waited {
            Some(Ok(status)) => Some(status), // Never signal after successful reaping.
            Some(Err(error)) => {
                native(&context,Some(&reference),"wait_child",&error);
                exchange.failure = Some(Failure::uncertain("subprocess_wait_failed"));
                None
            }
            None => {
                let code = if cancel.is_cancelled() {
                    "cancelled"
                } else {
                    "subprocess_timeout"
                };
                exchange.failure = Some(Failure::uncertain(code));
                signal(&context,&reference,pgid,Signal::SIGTERM);
                // If wait succeeds during grace, no group signal follows it.
                match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
                    Ok(Ok(status)) => Some(status),
                    Ok(Err(error)) => {native(&context,Some(&reference),"cleanup_wait_child",&error);None},
                    Err(_) => {
                        signal(&context,&reference,pgid,Signal::SIGKILL);
                        final_wait(child.wait(),FINAL_WAIT_TIMEOUT).await.map_err(|error|native(&context,Some(&reference),"final_wait",&error)).ok()
                    }
                }
            }
        }
    };
    if let Some(status) = status {
        exchange.process.settled = true;
        exchange.process.exit_code = status.code();
        exchange.process.signal = status.signal();
    } else {
        exchange.failure = Some(Failure::uncertain("subprocess_settlement_uncertain"));
    }
    exchange.process.stdout_eof = out.eof;
    exchange.process.stderr_eof = err.eof;
    if (!out.eof || !err.eof) && exchange.failure.is_none() {
        exchange.failure = Some(Failure::uncertain("subprocess_drain_uncertain"));
    }
    exchange.stdout_base64 = STANDARD.encode(&out.bytes);
    exchange.stdout_truncated = out.truncated;
    if let Some(evidence) = &mut exchange.evidence {
        evidence.errors.extend(out.errors);
    }
    if exchange.failure.is_some()||exchange.process.exit_code!=Some(0){err.observation.mark_abnormal();}
    let owner_receipt = err.observation.terminal_cancel_stopped();
    exchange.observed_reports=err.observation.finish_async(err.eof,serde_json::to_value(&exchange.process).expect("process facts")).await.ok();
    if exchange.observed_reports.as_ref().is_some_and(|reports|matches!(reports.retention_state,protocol::observation::RetentionState::Failed|protocol::observation::RetentionState::Unconfirmed)) {
        exchange.failure=Some(Failure::uncertain("output_delivery_failed"));
    }
    if owner_receipt && cancel.is_cancelled() && exchange.process.exit_code == Some(1)
        && matches!(killpg(pgid, None), Err(nix::errno::Errno::ESRCH))
        && out.eof && err.eof && !out.truncated
        && let Some(failure) = &mut exchange.failure
        && failure.code == "cancelled"
        && let Some(reports) = &exchange.observed_reports
        && let (Some(trace), Some(id)) = (tool_trace, expected_input["request_id"].as_str())
        && crate::reply::confirms_cancellation(&out.bytes, reports, trace, id)
    {
        failure.details = Some(serde_json::json!({(protocol::report::CANCEL_WORK_STOPPED): true}));
    }
    exchange
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_receipt_requires_valid_correlated_tool_output() {
        let program = r#"import json, pathlib, signal, sys, time, uuid
request = json.load(sys.stdin)
def stop(*args):
    trace, request_id = request['trace_id'], request['request_id']
    print(json.dumps(dict(protocol='mrc-component', version=1, trace_id=trace,
                          request_id=request_id, result={})), flush=True)
    if sys.argv[2] == 'malformed': print('invalid diagnostic', file=sys.stderr)
    report = dict(protocol='mrc-message', version=2, record='report', component='fixture',
                  component_version='1', trace_id=trace, request_id=request_id,
                  instance_id=str(uuid.uuid4()), report_id=str(uuid.uuid4()), timestamp_ms=1,
                  disposition='terminal', level='error', outcome='cancelled', code='cancelled',
                  message='Tool stopped', facts_version=1, facts={'cancel_work_stopped':True})
    if sys.argv[2] == 'wrong_request': report['request_id'] = 'another-request'
    print(json.dumps(report), file=sys.stderr, flush=True)
    sys.exit(1)
signal.signal(signal.SIGTERM, stop)
pathlib.Path(sys.argv[1]).touch()
time.sleep(20)
"#;
        for mode in ["valid", "wrong_request", "malformed"] {
            let dir = tempfile::tempdir().unwrap();
            let ready = dir.path().join("ready");
            let cancel = CancellationToken::new();
            let signal = async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !ready.exists() { tokio::time::sleep(Duration::from_millis(5)).await; }
                }).await.unwrap();
                cancel.cancel();
            };
            let args = ["-c", program, ready.to_str().unwrap(), mode];
            let work = invoke(Path::new("/usr/bin/python3"), &args,
                br#"{"trace_id":"00000000-0000-4000-8000-000000000001","request_id":"request"}
"#.to_vec(), None, Duration::from_secs(10), 65536, &cancel);
            let (_, result) = tokio::join!(signal, work);
            let failure = result.failure.unwrap();
            assert_eq!(failure.code, "cancelled");
            assert!(failure.effects_uncertain);
            assert_eq!(failure.details.is_some(), mode == "valid", "{mode}");
        }
    }

    #[tokio::test]
    async fn final_wait_bounds_an_unsettled_process_and_preserves_wait_errors() {
        // Simulate an OS wait that never resolves; SIGKILL cannot reproduce every
        // kernel-level failure to settle using an ordinary userspace fixture.
        let status = tokio::time::timeout(
            Duration::from_secs(1),
            final_wait(std::future::pending(), Duration::from_millis(10)),
        )
        .await
        .expect("final wait must return within its deadline");
        assert_eq!(status.unwrap_err().kind(),std::io::ErrorKind::TimedOut);
        let error=final_wait(std::future::ready(Err(std::io::Error::from_raw_os_error(libc::ECHILD))),Duration::from_secs(1)).await.unwrap_err();
        assert_eq!(error.raw_os_error(),Some(libc::ECHILD));
    }

    #[tokio::test]
    async fn zero_timeout_allows_a_delayed_tool_to_complete() {
        let exchange = tokio::time::timeout(Duration::from_secs(3), invoke(
            Path::new("/bin/sh"), &["-c", "sleep 0.05; printf done"],
            vec![], None, Duration::ZERO, 1024, &CancellationToken::new(),
        )).await.expect("tool must complete");
        assert!(exchange.failure.is_none());
        assert!(exchange.process.settled);
        assert_eq!(exchange.process.exit_code, Some(0));
    }

    #[tokio::test]
    async fn closed_pipes_and_ignored_term_escalate_for_timeout_and_cancellation() {
        for cancelled in [false, true] {
            let cancel = CancellationToken::new();
            let trigger = cancel.clone();
            let task = tokio::spawn(async move {
                if cancelled {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    trigger.cancel();
                }
            });
            let exchange = tokio::time::timeout(
                Duration::from_secs(8),
                invoke(
                    Path::new("/bin/sh"),
                    &[
                        "-c",
                        "trap '' TERM; exec 1>&- 2>&-; while :; do sleep 1; done",
                    ],
                    vec![],
                    None,
                    if cancelled {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(100)
                    },
                    1024,
                    &cancel,
                ),
            )
            .await
            .expect("cleanup must be bounded");
            task.await.unwrap();
            let failure = exchange.failure.unwrap();
            assert_eq!(
                failure.code,
                if cancelled {
                    "cancelled"
                } else {
                    "subprocess_timeout"
                }
            );
            assert!(failure.effects_uncertain);
            assert!(exchange.process.settled);
            assert_eq!(exchange.process.signal, Some(9));
            assert!(exchange.process.stdout_eof && exchange.process.stderr_eof);
        }
    }

    #[tokio::test]
    async fn post_exit_held_pipes_enter_owned_group_cleanup_without_a_work_deadline() {
        let script="import sys,subprocess;sys.stdin.read();print('receipt',flush=True);subprocess.Popen([sys.executable,'-c','import signal,time;signal.signal(signal.SIGTERM,signal.SIG_IGN);time.sleep(10)'])";
        let exchange=tokio::time::timeout(Duration::from_secs(9),invoke(Path::new("/usr/bin/python3"),&["-c",script],vec![],None,Duration::ZERO,1024,&CancellationToken::new())).await.expect("post-exit settlement must be bounded");
        let failure=exchange.failure.unwrap();
        assert_eq!(failure.code,"subprocess_post_exit_drain_uncertain");assert!(failure.effects_uncertain);
        assert!(exchange.process.settled);assert_eq!(exchange.process.exit_code,Some(0));
        assert!(exchange.process.stdout_eof&&exchange.process.stderr_eof);
        assert_eq!(STANDARD.decode(exchange.stdout_base64).unwrap(),b"receipt\n");
    }
    #[tokio::test]
    async fn post_exit_short_tail_is_drained_without_failure() {
        let script="import sys,subprocess;sys.stdin.read();print('head',flush=True);subprocess.Popen([sys.executable,'-c',\"import time;time.sleep(.05);print('tail')\"])";
        let exchange=invoke(Path::new("/usr/bin/python3"),&["-c",script],vec![],None,Duration::ZERO,1024,&CancellationToken::new()).await;
        assert!(exchange.failure.is_none());assert_eq!(exchange.process.exit_code,Some(0));
        assert!(exchange.process.stdout_eof&&exchange.process.stderr_eof);
        assert_eq!(STANDARD.decode(exchange.stdout_base64).unwrap(),b"head\ntail\n");
    }
    #[tokio::test]
    async fn capture_setup_failure_never_spawns_and_retains_the_request() {
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("never-started");
        // A conflicting capture destination must fail before process creation.
        std::fs::create_dir(d.path().join("protocol.stdout")).unwrap();
        let command = format!("printf started > '{}'", marker.display());
        let mut exchange = invoke(
            Path::new("/bin/sh"),
            &["-c", &command],
            b"request bytes".to_vec(),
            Some(d.path()),
            Duration::from_secs(1),
            1024,
            &CancellationToken::new(),
        )
        .await;
        persist(&mut exchange);
        let failure = exchange.failure.unwrap();
        assert_eq!(failure.code, "evidence_capture_failed");
        assert!(!failure.effects_uncertain);
        assert!(exchange.process.pid.is_none());
        assert!(!marker.exists());
        assert_eq!(
            std::fs::read(&exchange.evidence.as_ref().unwrap().request).unwrap(),
            b"request bytes"
        );
        assert!(exchange.evidence.as_ref().unwrap().metadata.is_file());
    }
    #[tokio::test]
    async fn persistence_failure_preserves_memory_bytes_and_can_finish_draining() {
        // /dev/full deterministically fails writes without filling an actual filesystem.
        let mut stream = Stream {
            context:mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(None,None,None),
            reference:protocol::report::ObservationRef{observation_id:mrc_reporting::fresh_id(),component:None,request_id:None},
            reader: &b"partial evidence"[..],
            bytes: vec![],
            file: Some(
                std::fs::OpenOptions::new()
                    .write(true)
                    .open("/dev/full")
                    .unwrap(),
            ),
            limit: 1024,
            truncated: false,
            eof: false,
            read_failed: false,
            errors: vec![],
        };
        assert_eq!(stream.drain(true).await, Err("evidence_capture_failed"));
        assert_eq!(stream.bytes, b"partial evidence");
        assert!(!stream.errors.is_empty());
        stream.drain(false).await.unwrap();
        assert!(stream.eof);
    }
    #[tokio::test]
    async fn output_limit_is_explicit_and_retains_the_prefix() {
        let mut stream = Stream {
            context:mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(None,None,None),
            reference:protocol::report::ObservationRef{observation_id:mrc_reporting::fresh_id(),component:None,request_id:None},
            reader: &b"complete raw bytes"[..],
            bytes: vec![],
            file: None,
            limit: 8,
            truncated: false,
            eof: false,
            read_failed: false,
            errors: vec![],
        };
        assert_eq!(stream.drain(true).await, Err("subprocess_output_limit"));
        stream.drain(false).await.unwrap();
        assert!(stream.truncated && stream.eof);
        assert_eq!(stream.bytes, b"complete");
    }
}

#[cfg(test)]
mod retention_tests {
    use super::*;
    #[tokio::test]
    async fn file_retains_all_bytes_beyond_wire_limit_including_invalid_utf8() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("raw");
        let raw = [b"prefix".as_slice(), &[255, 128], &vec![254; 30_000]].concat();
        let mut stream = Stream {
            context:mrc_reporting::Reporter::new("mrc-execute",env!("CARGO_PKG_VERSION")).context(None,None,None),
            reference:protocol::report::ObservationRef{observation_id:mrc_reporting::fresh_id(),component:None,request_id:None},
            reader: &raw[..],
            bytes: vec![],
            file: Some(File::create(&path).unwrap()),
            limit: 3,
            truncated: false,
            eof: false,
            read_failed: false,
            errors: vec![],
        };
        assert_eq!(stream.drain(true).await, Err("subprocess_output_limit"));
        stream.drain(false).await.unwrap();
        assert!(stream.eof && stream.truncated && stream.errors.is_empty());
        assert_eq!(stream.bytes, b"pre");
        assert_eq!(std::fs::read(path).unwrap(), raw);
    }
}
