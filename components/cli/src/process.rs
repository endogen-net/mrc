//! Component-owned executable transport. The child owns descendant lifecycle.
//! Signal requests are never interpreted as confirmed cancellation.
use crate::framing::{Error as FrameError, Frames};
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use std::{
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::{Instant, interval},
};
use tokio_util::sync::CancellationToken;

pub struct Launch<'a> {
    pub ssh: Option<&'a protocol::interfaces::ssh::Connection>,
    pub command: &'a Path,
    pub args: &'a [String],
    pub cwd: Option<&'a Path>,
    pub input: &'a [u8],
    pub frame_limit: usize,
    pub output_limit: usize,
}
pub struct Observed {
    pub exit: ExitStatus,
    pub observed_reports: protocol::observation::ObservedReports,
    pub cancellation_requested: bool,
    /// Transport or consumer error; never a child-supplied error string.
    pub error: Option<&'static str>,
}
pub struct Failure {
    pub causes:Vec<String>,pub dependencies:Vec<protocol::report::ObservationRef>,
    pub uncertain: bool,
    pub message: &'static str,
}
fn native(context:&mrc_reporting::Context,reference:&protocol::report::ObservationRef,phase:&str,error:&std::io::Error){
 let mut facts=mrc_reporting::io_facts(error);facts.insert("phase".into(),serde_json::json!(phase));
 if let Ok(mut header)=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"dependency_io_failed","Dependency process boundary failed",facts){header.dependencies=Some(vec![reference.clone()]);let _=context.emit(header);}
}
// Give Run time to perform its own descendant cleanup before escalating.
const CLEANUP_GRACE: Duration = Duration::from_secs(5);
const KILL_GRACE: Duration = Duration::from_secs(1);
async fn observe(
    mut reader: impl AsyncRead + Unpin,
    stop: &CancellationToken,
    frame_limit: usize,
    output_limit: usize,
    context:&mrc_reporting::Context,reference:&protocol::report::ObservationRef,
    consume: &mut impl FnMut(&[u8],&protocol::report::ObservationRef) -> Result<(), &'static str>,
) -> Option<&'static str> {
    let mut frames = Frames::new(frame_limit);
    let mut buffer = [0; 8192];
    let mut total = 0usize;
    let mut error = None;
    loop {
        let n = match reader.read(&mut buffer).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) => {
                native(context,reference,"read_stdout",&error);stop.cancel();
                return Some("subprocess stdout read failed");
            }
        };
        if error.is_some() {
            continue;
        } // drain after rejection, never interpret more data
        total = total.saturating_add(n);
        if total > output_limit {
            error = Some("subprocess output exceeds client limit");
        } else {
            let result = frames.feed(&buffer[..n], |f| {
                consume(f,reference).map_err(|e| {
                    error = Some(e);
                    FrameError::Rejected
                })
            });
            if let Err(e) = result {
                error.get_or_insert(match e {
                    FrameError::FrameLimit => "subprocess frame exceeds client limit",
                    _ => "invalid framed subprocess output",
                });
            }
        }
        if error.is_some() {
            stop.cancel();
        }
    }
    if error.is_none() && frames.finish().is_err() {
        error = Some("truncated subprocess frame");
        stop.cancel();
    }
    error
}
/// Bound cleanup after cancellation, transport rejection, or child exit with
/// inherited pipes still open. Only signal the direct child; forced termination
/// or incomplete pipe cleanup cannot confirm descendant cleanup.
pub async fn invoke(
    launch: Launch<'_>, cancel: &CancellationToken,
    mut consume: impl FnMut(&[u8],&protocol::report::ObservationRef) -> Result<(), &'static str>,
) -> Result<Observed, Failure> {
    if cancel.is_cancelled() {return Err(Failure{uncertain:false,message:"Dependency was not started",causes:Vec::new(),dependencies:Vec::new()});}
    let admitted:serde_json::Value=serde_json::from_slice(launch.input).unwrap_or(serde_json::Value::Null);
    let expected=protocol::error_store::Expected {
        component:None,executable:Some(launch.command.display().to_string()),
        operation:admitted["operation"].as_str().map(str::to_owned),
        trace_id:admitted["trace_id"].as_str().and_then(|s|s.parse().ok()),
        request_id:admitted["request_id"].as_str().map(str::to_owned),
    };
    let mut observer=mrc_invocation::observation::for_request("mrc-cli",env!("CARGO_PKG_VERSION"),expected,launch.ssh.is_some()).map_err(|e| {
        let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(None,None,None);
        let _=context.error("observer_configuration_failed","Error observation configuration is invalid",mrc_reporting::io_facts(&e),None,false);
        Failure{uncertain:false,message:"Dependency was not started",causes:Vec::new(),dependencies:Vec::new()}
    })?;
    let native_context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(admitted["trace_id"].as_str().and_then(|s|s.parse().ok()),None,None);
    observer.on_retention_failure(|facts,reader| {
        let mut journal=mrc_emergency::Journal::from_environment(mrc_emergency::Entry::MrcCli,env!("CARGO_PKG_VERSION"));
        journal.retention_failure(None,facts,reader)
    });
    let reference=observer.reference();
    let mut command=match mrc_invocation::command(launch.command,launch.args,launch.ssh,launch.cwd) {
        Ok(command)=>Command::from(command),Err(error)=>{
            let cause=observer.native_failure("command_invalid","Dependency command could not be constructed",&std::io::Error::new(std::io::ErrorKind::InvalidInput,error),Default::default()).ok();
            let _=observer.finish_async(true,serde_json::json!({"spawned":false})).await;
            return Err(Failure{uncertain:false,message:"Dependency was not started",causes:cause.into_iter().collect(),dependencies:vec![reference.clone()]});
        }
    };
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).kill_on_drop(true);
    let mut child=match command.spawn() {Ok(child)=>child,Err(error)=>{
        let cause=observer.native_failure("spawn_failed","Dependency could not be started",&error,Default::default()).ok();
        let _=observer.finish_async(true,serde_json::json!({"spawned":false})).await;
        return Err(Failure{uncertain:false,message:"Dependency was not started",causes:cause.into_iter().collect(),dependencies:vec![reference.clone()]});
    }};
    let pid=Pid::from_raw(child.id().expect("spawned child PID") as i32);
    let mut stdin=child.stdin.take().expect("piped stdin");
    let stdout=child.stdout.take().expect("piped stdout");
    let mut stderr=child.stderr.take().expect("piped stderr");
    let stop=CancellationToken::new();let mut eof=false;
    let mut exit=None;let mut error=None;let mut requested=false;let mut forced=false;
    let mut deadline=None;let mut pipes_done=false;let mut diagnostic_done=false;let mut fatal=false;
    {
        let pipes=async {
            let (input,output)=tokio::join!(async {
                let result=stdin.write_all(launch.input).await;drop(stdin);
                if let Err(error)=result{native(&native_context,&reference,"write_stdin",&error);stop.cancel();Some("subprocess input write failed")}else{None}
            },observe(stdout,&stop,launch.frame_limit,launch.output_limit,&native_context,&reference,&mut consume));
            input.or(output)
        };
        let diagnostic=async {
            if let Err(error)=observer.drain(&mut stderr,&mut eof).await {
                stop.cancel();let _=observer.native_failure("stderr_read_failed","Dependency stderr read failed",&error,Default::default());
                Some("subprocess stderr read failed")
            }else{None}
        };
        tokio::pin!(pipes);tokio::pin!(diagnostic);
        let mut tick=interval(Duration::from_millis(10));
        loop {
            if exit.is_none() {match child.try_wait(){Ok(status)=>exit=status,Err(error)=>{native(&native_context,&reference,"poll_child",&error);fatal=true;break;}}}
            if exit.is_some() {
                if pipes_done&&diagnostic_done {break;}
                deadline.get_or_insert(Instant::now()+CLEANUP_GRACE);
            }
            if (cancel.is_cancelled()||stop.is_cancelled())&&deadline.is_none() {
                requested=cancel.is_cancelled();
                if exit.is_none(){if let Err(native_error)=kill(pid,Signal::SIGTERM){native(&native_context,&reference,"signal_child",&std::io::Error::from_raw_os_error(native_error as i32));error=Some("dependency signal failed");}}
                deadline=Some(Instant::now()+CLEANUP_GRACE);
            }
            requested|=cancel.is_cancelled();
            if deadline.is_some_and(|d|Instant::now()>=d) {
                if exit.is_some()||forced {fatal=true;break;}
                if let Err(native_error)=kill(pid,Signal::SIGKILL){native(&native_context,&reference,"kill_child",&std::io::Error::from_raw_os_error(native_error as i32));error=Some("dependency kill failed");}
                forced=true;deadline=Some(Instant::now()+KILL_GRACE);
            }
            tokio::select!{biased;
                _=cancel.cancelled(),if !requested=>{},
                _=stop.cancelled(),if deadline.is_none()=>{},
                result=&mut pipes,if !pipes_done=>{error=error.or(result);pipes_done=true;},
                result=&mut diagnostic,if !diagnostic_done=>{error=error.or(result);diagnostic_done=true;},
                _=tick.tick()=>{},
            }
        }
    }
    if fatal&&exit.is_none(){
        if let Err(native_error)=kill(pid,Signal::SIGKILL){native(&native_context,&reference,"cleanup_kill_child",&std::io::Error::from_raw_os_error(native_error as i32));}
        match tokio::time::timeout(KILL_GRACE,child.wait()).await{Ok(Ok(status))=>exit=Some(status),Ok(Err(error))=>native(&native_context,&reference,"cleanup_reap_child",&error),Err(_)=>native(&native_context,&reference,"cleanup_reap_child",&std::io::Error::new(std::io::ErrorKind::TimedOut,"child settlement deadline"))}
    }
    if fatal||forced||error.is_some(){observer.mark_abnormal();}
    let observed_reports=observer.finish_async(eof,serde_json::json!({"pid":pid.as_raw(),"exit_code":exit.and_then(|s|s.code()),"forced":forced,"cleanup_unconfirmed":fatal})).await.map_err(|_|Failure{uncertain:true,message:"Dependency settlement unconfirmed",causes:Vec::new(),dependencies:vec![reference.clone()]})?;
    if fatal||forced {let cause=observed_reports.terminal_summary.as_ref().map(|t|t.report_id.clone());return Err(Failure{uncertain:true,message:"Dependency settlement unconfirmed",causes:cause.into_iter().collect(),dependencies:vec![reference.clone()]});}
    let status=exit.expect("completed child");
    if mrc_invocation::transport_lost(launch.ssh,status.code()){error=Some("SSH transport lost; remote effects uncertain");}
    Ok(Observed{exit:status,observed_reports,cancellation_requested:requested,error})
}
