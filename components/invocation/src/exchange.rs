//! One-shot structured endpoint invocation. No protocol, retry, provider or tool knowledge.
//! Bound cleanup of the owned child only; descendants/remote effects may remain uncertain.
use crate::failure::Failure;
use protocol::interfaces::invocation::Endpoint;
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;
const LIMIT: usize = 32 * 1024 * 1024;
// Fixed transport policy, not endpoint business configuration. Cleanup cannot
// extend the operation indefinitely, even when descendants retain pipe handles.
const TERM_GRACE: Duration = Duration::from_secs(2);
const KILL_GRACE: Duration = Duration::from_secs(1);
const POST_EXIT_DRAIN: Duration = Duration::from_secs(2);
fn native(context:&mrc_reporting::Context,reference:&protocol::report::ObservationRef,phase:&str,error:&std::io::Error)->Option<String>{
 let mut facts=mrc_reporting::io_facts(error);facts.insert("phase".into(),phase.into());
 let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"endpoint_io_failed","Dependency process boundary failed",facts).ok()?;header.dependencies=Some(vec![reference.clone()]);context.emit(header).ok().map(|r|r.id().into())
}
struct SignalGuard {
    pid: Pid,
    armed: bool,
    context:mrc_reporting::Context,reference:protocol::report::ObservationRef,
}
impl SignalGuard {
    fn signal(&self, signal: Signal) {
        if self.armed {
            if let Err(error)=kill(self.pid,signal){let _=native(&self.context,&self.reference,"signal_child",&std::io::Error::from_raw_os_error(error as i32));}
        }
    }
}
impl Drop for SignalGuard {
    fn drop(&mut self) {
        // Best effort on an abandoned future, never a signal after reaping.
        self.signal(Signal::SIGTERM);
    }
}
pub struct Captured {
    /// Final terminal control fact. Caller must still validate owner,
    /// correlation, product and process settlement before using it.
    pub terminal_cancel_stopped: bool,
    pub streams_finished: bool,
    /// Actual bytes read, independently of the retained representation.
    pub stdout_bytes: usize,
    pub bytes: Zeroizing<Vec<u8>>,
    pub exit: Option<i32>,
    pub observed_reports: protocol::observation::ObservedReports,
    pub interruption: Option<Failure>,
}
pub async fn invoke(
    endpoint: &Endpoint,
    input: Vec<u8>,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Captured, Failure> {
    invoke_bounded(endpoint,input,timeout,cancel,LIMIT).await
}
/// Explicit component-owned stdout bound.
pub async fn invoke_bounded(
    endpoint:&Endpoint, input:Vec<u8>, timeout:Duration, cancel:&CancellationToken, stdout_limit:usize,
) -> Result<Captured,Failure> {
    invoke_stdout(endpoint,input,timeout,cancel,&mut |chunk,bytes| {
        let remaining=stdout_limit-bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if chunk.len()>remaining {return Err(Failure::uncertain("endpoint_output_limit"));}
        Ok(())
    }).await
}
/// Explicit caller-owned report presentation/storage; ordinary invocation policy is unchanged.
pub async fn invoke_reported(
    endpoint:&Endpoint,input:Vec<u8>,timeout:Duration,cancel:&CancellationToken,context:mrc_reporting::Context,selection:crate::observation::RetentionSelection,
)->Result<Captured,Failure>{
    invoke_bounded_reported(endpoint,input,timeout,cancel,LIMIT,context,selection).await
}
pub async fn invoke_bounded_reported(
    endpoint:&Endpoint,input:Vec<u8>,timeout:Duration,cancel:&CancellationToken,limit:usize,context:mrc_reporting::Context,selection:crate::observation::RetentionSelection,
)->Result<Captured,Failure>{
    let mut consume=|chunk:&[u8],bytes:&mut Zeroizing<Vec<u8>>| {
        let remaining=limit-bytes.len();bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if chunk.len()>remaining {return Err(Failure::uncertain("endpoint_output_limit"));} Ok(())
    };
    invoke_consumer_reported(endpoint,input,timeout,cancel,&mut Synchronous(&mut consume),Some((context,selection))).await
}
pub trait AsyncStdoutConsumer {
    fn consume(&mut self,bytes:&[u8], retained:&mut Zeroizing<Vec<u8>>) -> impl std::future::Future<Output=Result<(),Failure>> + Send;
}
type StdoutConsumer<'a> = dyn FnMut(&[u8], &mut Zeroizing<Vec<u8>>)->Result<(),Failure> + Send + 'a;
struct Synchronous<'a>(&'a mut StdoutConsumer<'a>);
impl AsyncStdoutConsumer for Synchronous<'_> {
    async fn consume(&mut self,bytes:&[u8],retained:&mut Zeroizing<Vec<u8>>)->Result<(),Failure> {(self.0)(bytes,retained)}
}
pub async fn invoke_stdout<'a>(
    endpoint:&Endpoint,input:Vec<u8>,timeout:Duration,cancel:&CancellationToken,
    consume:&'a mut StdoutConsumer<'a>,
)->Result<Captured,Failure> {
    invoke_consumer(endpoint,input,timeout,cancel,&mut Synchronous(consume)).await
}
pub async fn invoke_consumer(
    endpoint:&Endpoint,input:Vec<u8>,timeout:Duration,cancel:&CancellationToken,
    consume:&mut impl AsyncStdoutConsumer,
)->Result<Captured,Failure> {
    invoke_consumer_reported(endpoint,input,timeout,cancel,consume,None).await
}
// Invocation owns mechanics and observations, not the caller's domain policy.
async fn invoke_consumer_reported(
    endpoint:&Endpoint,input:Vec<u8>,timeout:Duration,cancel:&CancellationToken,
    consume:&mut impl AsyncStdoutConsumer,reporting:Option<(mrc_reporting::Context,crate::observation::RetentionSelection)>,
)->Result<Captured,Failure> {
    if cancel.is_cancelled() {
        return Err(Failure::new("cancelled"));
    }
    let envelope:serde_json::Value=serde_json::from_slice(&input).unwrap_or(serde_json::Value::Null);
    let expected=protocol::error_store::Expected{component:None,trace_id:envelope.get("trace_id").and_then(|v|serde_json::from_value(v.clone()).ok()),request_id:envelope.get("request_id").and_then(|v|v.as_str()).map(str::to_owned),operation:envelope.get("operation").and_then(|v|v.as_str()).map(str::to_owned),executable:Some(endpoint.command.to_string_lossy().into())};
    let selection=reporting.as_ref().map(|(_,s)|Ok(s.clone())).unwrap_or_else(crate::observation::RetentionSelection::from_env).map_err(|e|{
        let context=mrc_reporting::Reporter::new("mrc-invocation",env!("CARGO_PKG_VERSION")).context(None,None,None);
        let _=context.error("retention_configuration_invalid","Invalid selected error retention",mrc_reporting::io_facts(&e),None,false);Failure::new("input_invalid")
    })?;
    let context=mrc_reporting::Reporter::new("mrc-invocation",env!("CARGO_PKG_VERSION")).context(envelope["trace_id"].as_str().and_then(|s|s.parse().ok()),None,None);
    let context=reporting.map(|(context,_)|context).unwrap_or(context);
    let mut observation=crate::observation::for_request_selected(context.component(),env!("CARGO_PKG_VERSION"),expected,endpoint.ssh.is_some(),selection.clone()).with_reporting(context.clone());
    let reference=observation.reference();
    let input = Zeroizing::new(input);
    let child = Command::from(crate::command_selected(&endpoint.command, &endpoint.args, endpoint.ssh.as_ref(), None, &selection)
        .map_err(|error|{Failure::new("input_invalid").caused(native(&context,&reference,"construct_command",&std::io::Error::new(std::io::ErrorKind::InvalidInput,error))).dependency(reference.clone())})?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(false)
        .spawn();
    let mut child=match child {Ok(child)=>child,Err(error)=>{
        let report_id=observation.native_failure("endpoint_spawn_failed","Dependency could not start",&error,Default::default()).ok();
        let _=observation.finish_async(false,serde_json::json!({"started":false})).await;return Err(Failure::new("endpoint_spawn_failed").caused(report_id).dependency(reference));
    }};
    let pid = Pid::from_raw(child.id().expect("spawned PID") as i32);
    let mut guard = SignalGuard { pid, armed: true,context:context.clone(),reference:reference.clone() };
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut stderr = child.stderr.take().expect("stderr");
    let mut stderr_eof=false;
    let mut bytes = Zeroizing::new(Vec::new());
    let mut stdout_bytes=0;
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut interruption = None;
    let mut escalated = false;
    let mut stream_failed = false;
    let mut io_done = false;let mut stderr_done=false;
    let mut status = None;
    let post_exit=tokio::time::sleep(POST_EXIT_DRAIN);
    tokio::pin!(post_exit);
    {
        // Buffers live outside the future: cutting off pipe draining does not
        // discard a complete terminal reply already received during cleanup.
        let exchange = async {
            tokio::try_join!(
                async {
                    let r = stdin.write_all(&input).await;
                    drop(stdin);
                    r.map_err(|error|{Failure::uncertain("endpoint_write_failed").caused(native(&context,&reference,"write_stdin",&error)).dependency(reference.clone())})
                },
                async {
                    let mut stdout=stdout;
                    let mut buf=Zeroizing::new([0u8;8192]);
                    loop {
                        let n=stdout.read(&mut *buf).await.map_err(|error|{Failure::uncertain("endpoint_read_failed").caused(native(&context,&reference,"read_stdout",&error)).dependency(reference.clone())})?;
                        if n==0 {break;}
                        stdout_bytes+=n;
                        consume.consume(&buf[..n], &mut bytes).await?;
                    }
                    Ok::<(),Failure>(())
                }
            )?;
            Ok::<(), Failure>(())
        };
        let stderr_work=async {
            observation.drain(&mut stderr,&mut stderr_eof).await.map_err(|e|{
                Failure::uncertain("endpoint_read_failed").caused(observation.native_failure("endpoint_read_failed","Dependency stderr read failed",&e,Default::default()).ok()).dependency(reference.clone())
            })
        };
        tokio::pin!(stderr_work);
        tokio::pin!(exchange);
        loop {
            if io_done && stderr_done && status.is_some() {
                break;
            }
            let cause = tokio::select! { biased;
                _ = &mut post_exit, if status.is_some() => {
                    // The leader is already reaped: drop pending pipes, never
                    // signal its old PID or claim descendants/remote effects stopped.
                    interruption.get_or_insert_with(||Failure::uncertain("endpoint_post_exit_drain_uncertain").dependency(reference.clone()));
                    break;
                },
                _ = cancel.cancelled(), if interruption.is_none() => {
                    Some(Failure::uncertain("cancelled"))
                },
                _ = &mut deadline, if !timeout.is_zero() || interruption.is_some() => {
                    if interruption.is_none() {
                        Some(Failure::uncertain("endpoint_timeout"))
                    } else if !escalated && guard.armed {
                        // Only the unreaped endpoint PID is owned here. Killing
                        // it is not proof that its tools or remote effects stopped.
                        guard.signal(Signal::SIGKILL);
                        escalated = true;
                        deadline.as_mut().reset(tokio::time::Instant::now() + KILL_GRACE);
                        None
                    } else {
                        break;
                    }
                },
                r=&mut stderr_work,if !stderr_done=>{stderr_done=true;stream_failed |= r.is_err();r.err()},
                r = &mut exchange, if !io_done => {
                    io_done = true;
                    stream_failed |= r.is_err();
                    r.err()
                },
                r = child.wait(), if status.is_none() => {
                    // Reaping and guard disarming happen in the same poll. Never
                    // signal this numeric PID after either wait success or error.
                    guard.armed = false;
                    let failure = r.as_ref().err().map(|error|{Failure::uncertain("endpoint_wait_failed").caused(native(&context,&reference,"wait_child",error)).dependency(reference.clone())});
                    status = Some(r);
                    post_exit.as_mut().reset(tokio::time::Instant::now()+POST_EXIT_DRAIN);
                    failure
                },
            };
            if interruption.is_none()
                && let Some(f) = cause
            {
                interruption = Some(f);
                guard.signal(Signal::SIGTERM);
                deadline
                    .as_mut()
                    .reset(tokio::time::Instant::now() + TERM_GRACE);
            }
        }
    } // Drop pending I/O here rather than waiting for escaped pipe holders.
    // If KILL did not reap within its budget, Tokio's child drop/reaper owns the
    // outstanding wait. No blocking wait, cleanup success claim, or retry.
    let exit = status.and_then(Result::ok).and_then(|s| s.code());
    if crate::transport_lost(endpoint.ssh.as_ref(),exit) {interruption.get_or_insert_with(||Failure::uncertain("endpoint_read_failed"));}
    if exit!=Some(0)||interruption.is_some(){observation.mark_abnormal();}
    let terminal_cancel_stopped=observation.terminal_cancel_stopped();
    let observed_reports=observation.finish_async(stderr_eof,serde_json::json!({"exit_code":exit,"interruption":interruption.as_ref().map(|f|f.code)})).await.map_err(|_|Failure::uncertain("endpoint_read_failed"))?;
    if let Some(failure)=interruption.as_mut(){failure.links.merge(crate::dependency_records::Links::observed(&observed_reports));}
    Ok(Captured {
        terminal_cancel_stopped,
        streams_finished: io_done && stderr_done && stderr_eof && !escalated && !stream_failed,
        stdout_bytes,
        bytes,
        observed_reports,
        exit,
        interruption,
    })
}

pub fn encode(v: &impl serde::Serialize) -> Result<Vec<u8>, Failure> {
    let bytes = serde_json::to_vec(v).map_err(|_| Failure::new("request_encode_failed"))?;
    if bytes.len() > 16_777_216 {
        return Err(Failure::new("request_limit"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    fn python(script: &str) -> Endpoint {
        Endpoint {
            client: None,
            ssh:None, discovery:None, command: "python3".into(),
            args: vec!["-c".into(), script.into()],
        }
    }

    #[tokio::test]
    async fn normal_protocol_exchange_has_no_interruption() {
        let endpoint = python("import json,sys; r=json.load(sys.stdin); print(json.dumps(r))");
        let cap = invoke(
            &endpoint,
            b"{\"version\":1}".to_vec(),
            Duration::from_secs(5),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&cap.bytes).unwrap(),
            json!({"version":1})
        );
        assert_eq!(cap.exit, Some(0));
        assert!(cap.interruption.is_none());
    }

    #[tokio::test]
    async fn post_exit_held_pipes_return_uncertainty_without_signalling_after_reaping() {
        let dir=tempfile::tempdir().unwrap();let marker=dir.path().join("descendant-finished");
        let holder=format!("import pathlib,time;time.sleep(3);pathlib.Path({:?}).write_text('finished')",marker.to_str().unwrap());
        let script=format!("import sys,subprocess;sys.stdin.read();print('receipt',flush=True);subprocess.Popen([sys.executable,'-c',{:?}])",holder);
        let cap=tokio::time::timeout(Duration::from_secs(5),invoke(&python(&script),vec![],Duration::ZERO,&CancellationToken::new())).await.expect("post-exit settlement must be bounded").unwrap();
        assert_eq!(cap.exit,Some(0));assert_eq!(&*cap.bytes,b"receipt\n");
        let failure=cap.interruption.unwrap();assert_eq!(failure.code,"endpoint_post_exit_drain_uncertain");assert!(failure.uncertain);
        // Run never owned the descendant. Its natural finish confirms no group
        // signal was sent after reaping the direct endpoint.
        tokio::time::timeout(Duration::from_secs(3),async{
            while !marker.exists(){tokio::time::sleep(Duration::from_millis(10)).await;}
        }).await.expect("descendant was not allowed to finish naturally");
    }
    #[tokio::test]
    async fn post_exit_short_tail_is_drained_without_failure() {
        let cap=invoke(&python("import sys,subprocess;sys.stdin.read();print('head',flush=True);subprocess.Popen([sys.executable,'-c',\"import time;time.sleep(.05);print('tail')\"])"),vec![],Duration::ZERO,&CancellationToken::new()).await.unwrap();
        assert_eq!(cap.exit,Some(0));assert!(cap.interruption.is_none());assert_eq!(&*cap.bytes,b"head\ntail\n");
    }
    #[tokio::test]
    async fn timeout_bounds_wait_after_eof_and_retains_received_bytes() {
        let endpoint = python(
            "import os,signal,sys,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\nsys.stdin.read()\nsys.stdout.write('{\"version\":1}');sys.stdout.flush()\nos.close(1);os.close(2)\ntime.sleep(30)",
        );
        let start = Instant::now();
        let cap = tokio::time::timeout(
            Duration::from_secs(6),
            invoke(
                &endpoint,
                vec![],
                Duration::from_millis(500),
                &CancellationToken::new(),
            ),
        )
        .await
        .expect("cleanup exceeded its bound")
        .unwrap();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(&*cap.bytes, b"{\"version\":1}");
        assert_eq!(cap.exit, None); // Killed is not a terminal-success exit.
        let failure = cap.interruption.unwrap();
        assert_eq!(failure.code, "endpoint_timeout");
        assert!(failure.uncertain);
    }

    #[tokio::test]
    async fn output_limit_starts_bounded_cleanup_before_operation_deadline() {
        let endpoint = python(
            "import signal,sys,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\nsys.stdin.read()\nsys.stdout.buffer.write(b'x' * (33 * 1024 * 1024));sys.stdout.flush()\ntime.sleep(30)",
        );
        let cap = tokio::time::timeout(
            Duration::from_secs(7),
            invoke(
                &endpoint,
                vec![],
                Duration::from_secs(30),
                &CancellationToken::new(),
            ),
        )
        .await
        .expect("output overflow did not begin bounded cleanup")
        .unwrap();
        assert_eq!(cap.bytes.len(), LIMIT);
        let failure = cap.interruption.unwrap();
        assert_eq!(failure.code, "endpoint_output_limit");
        assert!(failure.uncertain);
    }

    #[tokio::test]
    async fn cancellation_bounds_blocked_input_and_pipe_draining() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("started");
        let script = format!(
            "import pathlib,signal,sys,time\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\npathlib.Path({:?}).write_text('started')\nsys.stdout.write('partial-reply');sys.stdout.flush()\ntime.sleep(30)",
            marker.to_str().unwrap()
        );
        let endpoint = python(&script);
        let cancel = CancellationToken::new();
        let send_cancel = async {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !marker.is_file() {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "fixture did not start"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            cancel.cancel();
        };
        // Larger than a pipe; the endpoint deliberately never reads stdin.
        let exchange = invoke(
            &endpoint,
            vec![b'x'; 1_048_576],
            Duration::from_secs(30),
            &cancel,
        );
        let (cap, ()) = tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(exchange, send_cancel)
        })
        .await
        .expect("cleanup exceeded its bound");
        let cap = cap.unwrap();
        assert_eq!(&*cap.bytes, b"partial-reply");
        assert_eq!(cap.exit, None);
        let failure = cap.interruption.unwrap();
        assert_eq!(failure.code, "cancelled");
        assert!(failure.uncertain);
    }
    #[tokio::test]
    async fn ssh_transport_preserves_bytes_and_disconnect_uncertainty() {
        use std::os::unix::fs::PermissionsExt;
        let dir=tempfile::tempdir().unwrap();
        let launcher=dir.path().join("ssh");
        std::fs::write(&launcher,"#!/bin/sh\nfor last; do :; done\nexec /bin/sh -c \"$last\"\n").unwrap();
        std::fs::set_permissions(&launcher,std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut endpoint=Endpoint {
            client: None,
            ssh:Some(protocol::interfaces::ssh::Connection {ssh_binary:launcher,destination:"fixture".into(),config_file:"/dev/null".into()}),
            command:"/bin/cat".into(),args:vec![],discovery:None,
        };
        let cap=invoke(&endpoint,b"request bytes\n".to_vec(),Duration::from_secs(5),&CancellationToken::new()).await.unwrap();
        assert_eq!(&*cap.bytes,b"request bytes\n");assert_eq!(cap.exit,Some(0));assert!(cap.interruption.is_none());
        endpoint.command="/bin/sh".into();endpoint.args=vec!["-c".into(),"exit 255".into()];
        let cap=invoke(&endpoint,vec![],Duration::from_secs(5),&CancellationToken::new()).await.unwrap();
        assert_eq!(cap.exit,Some(255));assert!(cap.interruption.unwrap().uncertain);
    }

}
