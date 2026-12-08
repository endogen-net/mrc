//! Owns shell execution and its child-process/output lifetime; never used by model.
use crate::process::Process;
use crate::outcome::Status;
use serde_json::{Value, json};
use std::{path::PathBuf, time::{Duration, Instant}};
use tokio::process::Command;
// Byte retention is a separate concern from process ownership/operation policy.
use crate::capture::Capture;
pub struct Outcome {
    pub elapsed_ms: Option<u64>,
    pub status: Status,
    pub error: Option<&'static str>,
    pub uncertain: bool,
    pub output: Value,
}
pub async fn run(
    a: crate::contract::Arguments,
    live: Option<std::sync::Arc<crate::live_output::Publisher>>,
    capture_directory: Option<PathBuf>,
    cancel: impl std::future::Future<Output = ()>,
    mut observe: impl FnMut(crate::shell_events::Event<'_>),
    context:mrc_reporting::Context,
) -> Outcome {
    // Host availability is an operation result, not a malformed request.
    if !a.cwd.as_ref().expect("admitted cwd").is_dir() {
        return Outcome { elapsed_ms: None, status: Status::Failed, error: Some("invalid_arguments"),
            uncertain: false, output: json!({"capture_setup":{"created_files":[]}}) };
    }
    if capture_directory.as_ref().is_some_and(|path| !path.is_dir()) {
        return Outcome { elapsed_ms: None, status: Status::Failed, error: Some("output_capture_setup_failed"),
            uncertain: false, output: json!({"capture_setup":{"created_files":[]}}) };
    }
    tokio::pin!(cancel);
    // Required recording destinations must open before any command side effect.
    let (out_file, err_file) = match crate::capture::destinations(capture_directory.as_deref()) {
        Ok(files) => files,
        Err((created,error)) => {let mut facts=mrc_reporting::io_facts(&error);facts.extend(json!({"phase":"create_command_capture","capture_directory":capture_directory,"created_files":created}).as_object().unwrap().clone());let _=context.error("output_capture_setup_failed","Required command capture could not be created",facts,None,false);return Outcome { elapsed_ms: None, status: Status::Failed,
            error: Some("output_capture_setup_failed"), uncertain: false,
            output: json!({"capture_setup":{"created_files":created}}) }},
    };
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &a.command]).current_dir(a.cwd.as_ref().expect("admitted cwd"));
    observe(crate::shell_events::Event::LaunchAttempted {
        shell: "/bin/sh", command: &a.command, cwd: a.cwd.as_deref().expect("admitted cwd"),
    });
    let started = Instant::now();
    let (mut process, stdout, stderr) = match Process::spawn(command,context.clone()) {
        Ok(process) => process,
        Err(error) => {
            let mut facts=mrc_reporting::io_facts(&error);facts.extend(json!({"phase":"spawn_shell","executable":"/bin/sh","cwd":a.cwd,"command":a.command}).as_object().unwrap().clone());let _=context.error("spawn_failed","Shell could not be started",facts,None,false);
            observe(crate::shell_events::Event::LaunchFailed { error: "spawn_failed" });
            let created = capture_directory.as_deref().map(|dir| crate::contract::capture_paths(dir).to_vec());
            return Outcome { elapsed_ms: None, status: Status::Failed, error: Some("spawn_failed"), uncertain: false,
                output: json!({"capture_setup":{"created_files":created.unwrap_or_default()}}) };
        }
    };
    observe(crate::shell_events::Event::Started);
    let mut stdout = Capture::new(stdout, a.max_output_bytes, out_file,context.clone());
    let mut stderr = Capture::new(stderr, a.max_output_bytes, err_file,context.clone());
    if let Some(live)=live {
        stdout.live=Some(crate::live_output::Pipe::new(live.clone(),mrc_discovery_protocol::interfaces::tool_exec::PipeStream::Stdout));
        stderr.live=Some(crate::live_output::Pipe::new(live,mrc_discovery_protocol::interfaces::tool_exec::PipeStream::Stderr));
    }
    let deadline = tokio::time::sleep(Duration::from_secs(a.timeout_seconds));
    tokio::pin!(deadline);
    // Observe exit without reaping while concurrently consuming both pipes.
    // EOF alone does not mean the shell has exited; exit alone does not mean EOF.
    let operation = async {
        let pipes = async { tokio::try_join!(stdout.drain(), stderr.drain()) };
        tokio::pin!(pipes);
        let mut drained = false;
        loop {
            tokio::select! {
                r=process.exited()=>break r.map_err(|code|(Status::Failed,code)),
                r=&mut pipes, if !drained=>{
                    r.map_err(|_|(Status::Failed,"operation_io_failed"))?;
                    drained = true;
                }
            }
        }
    };
    let result = tokio::select! {
        r=operation=>r,
        _=&mut cancel=>Err((Status::Cancelled,"cancelled")),
        _=&mut deadline, if a.timeout_seconds != 0=>Err((Status::Limit,"timeout")),
    };
    // The unreaped leader pins the group identity. Stop descendants NOW, not
    // after wait; no group signal is possible after this ownership transition.
    let cleanup = process.cleanup();
    let status = process.reap().await;
    // Stop at process settlement, before output draining and result delivery.
    let elapsed_ms = (cleanup.is_ok() && status.is_ok())
        .then(|| u64::try_from(started.elapsed().as_millis()).expect("process duration fits u64"));
    let result = if result.is_ok() && cleanup.is_ok() && status.is_ok() {
        let drain = async { tokio::try_join!(stdout.drain(), stderr.drain()) };
        tokio::select! {
            r=drain=>r.map(|_|()).map_err(|_|(Status::Failed,"output_drain_uncertain")),
            _=&mut cancel=>Err((Status::Cancelled,"cancelled")),
            _=&mut deadline, if a.timeout_seconds != 0=>Err((Status::Limit,"timeout")),
        }
    } else {
        result
    };
    // Bound escaped pipe holders on every failure path. Continue from retained
    // capture state, not a fresh capture that silently forgets consumed bytes.
    let drained = if result.is_err() || cleanup.is_err() || status.is_err() {
        tokio::time::timeout(
            Duration::from_secs(2),
            crate::capture::drain_remaining(&mut stdout, &mut stderr),
        )
        .await
        .map_err(|_| ())
        .and_then(|r| r.map(|_| ()).map_err(|_| ()))
    } else {
        Ok(())
    };
    stdout.finish_live();
    stderr.finish_live();
    // Preserve observed prefixes, raw-file references and completeness on ALL
    // post-spawn outcomes. Cleanup uncertainty overrides timeout/cancellation.
    let failure = cleanup
        .err()
        .map(|code| (Status::Failed, code))
        .or_else(|| status.as_ref().err().map(|code| (Status::Failed, *code)))
        .or_else(|| {
            drained
                .err()
                .map(|_| (Status::Failed, "output_drain_uncertain"))
        })
        .or_else(|| {
            (stdout.write_failed() || stderr.write_failed())
                .then_some((Status::Failed, "output_capture_failed"))
        })
        .or_else(|| result.err());
    let mut process_settled = cleanup.is_ok() && status.is_ok();
    let failure = if matches!(failure, Some((Status::Cancelled, "cancelled"))) && !process.group_gone().await {
        process_settled = false;
        Some((Status::Failed, "process_cleanup_uncertain"))
    } else { failure };
    use std::os::unix::process::ExitStatusExt;
    let output=serde_json::to_value(mrc_discovery_protocol::interfaces::tool_exec::ResultData {
        exit_code:status.as_ref().ok().and_then(|s|s.code()),signal:status.as_ref().ok().and_then(|s|s.signal()),
        command_success:status.as_ref().ok().map(|s|s.success()),process_settled,
        stdout:serde_json::from_value(stdout.observation()).expect("owned stream shape"),
        stderr:serde_json::from_value(stderr.observation()).expect("owned stream shape"),
    }).expect("owned exec result shape");
    let uncertain = cleanup.is_err() || status.is_err() || drained.is_err()
        || matches!(&failure, Some((_, "output_drain_uncertain" | "process_ownership_uncertain" | "process_settlement_uncertain" | "process_cleanup_uncertain")));
    let (status, error) = match failure {
        Some((status, code)) => (if uncertain { Status::Failed } else { status }, Some(code)),
        None => (Status::Completed, None),
    };
    if error.is_some()||output["command_success"]==false {
        let _=context.error("shell_operation_failed","External command did not complete successfully",json!({"cwd":a.cwd,"command":a.command,"process":output,"coverage":"available ordinary command excerpts and existing capture references; no successful-operation history"}).as_object().unwrap().clone(),None,uncertain);
    }
    Outcome { elapsed_ms, status, output, error, uncertain }
}
