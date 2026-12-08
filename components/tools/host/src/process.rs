//! Own the Execute adapter helper process and adapt the component public product.
//! Socket I/O and generic remote process settlement belong to Execute/Gate.
use crate::{contract::*, dependency::Call, output, session};
use serde_json::Value;
use std::{io::{self, Read, Write}, os::{fd::AsRawFd, unix::process::CommandExt}, process::{Child, Command, Stdio}, time::{Duration, Instant}};

fn nonblocking(fd: i32) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 { return Err(io::Error::last_os_error()); }
    Ok(())
}
// Observe without reaping: the child's PID cannot be reused while we signal its group.
fn exited(child: &Child) -> io::Result<bool> {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let n = unsafe { libc::waitid(libc::P_PID, child.id(), &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
    if n < 0 { return Err(io::Error::last_os_error()); }
    Ok(unsafe { info.si_pid() } != 0)
}
fn cleanup(child:&mut Child,observation:&mut mrc_invocation::observation::Observation,causes:&mut Vec<String>)->Result<std::process::ExitStatus,()> {
    let n=unsafe{libc::kill(-(child.id() as i32),libc::SIGKILL)};
    let signal_error=if n<0{Some(io::Error::last_os_error())}else{None};
    let signal_ok=signal_error.as_ref().is_none_or(|error|error.raw_os_error()==Some(libc::ESRCH));
    if !signal_ok{native(observation,causes,"signal_adapter_group",signal_error.as_ref().unwrap());}
    let deadline=Instant::now()+Duration::from_secs(CLEANUP_SECONDS);
    loop{match child.try_wait(){
        Ok(Some(status))=>return if signal_ok{Ok(status)}else{Err(())},
        Ok(None) if Instant::now()<deadline=>std::thread::sleep(Duration::from_millis(10)),
        Ok(None)=>{native(observation,causes,"reap_adapter",&io::Error::new(io::ErrorKind::TimedOut,"adapter settlement deadline expired"));return Err(());},
        Err(error)=>{native(observation,causes,"reap_adapter",&error);return Err(());},
    }}
}
fn native(observation:&mut mrc_invocation::observation::Observation,causes:&mut Vec<String>,phase:&str,error:&io::Error){
    let mut facts=serde_json::Map::new();facts.insert("phase".into(),phase.into());
    if let Ok(id)=observation.native_failure("dependency_io_failed","Adapter process boundary failed",error,facts){causes.push(id);}
}

pub fn invoke(call: Call) -> Value { invoke_with_cancel(call, &session::cancelled) }

/// Call-scoped cancellation for embedded callers; no global signal state is installed.
pub fn invoke_with_cancel(call: Call, cancelled: &dyn Fn() -> bool) -> Value {
    if cancelled() { return output::failure("cancelled", "cancelled", false); }
    let adapter=call.gate.as_ref().expect("tool-owned Gate call");
    let expected=protocol::error_store::Expected{component:Some("mrc-runtime-invoke".into()),trace_id:Some(call.trace_id),request_id:Some(adapter.id.clone()),operation:Some("invoke".into()),executable:Some(adapter.binary.clone())};
    let mut observation=match mrc_invocation::observation::for_request(COMPONENT,env!("CARGO_PKG_VERSION"),expected,false) {
        Ok(o)=>o,Err(error)=>{
            let context=mrc_reporting::Reporter::new(COMPONENT,env!("CARGO_PKG_VERSION")).context(Some(call.trace_id),None,None);
            let _=context.error("retention_configuration_invalid","Selected retention configuration is invalid",mrc_reporting::io_facts(&error),None,false);
            return output::failure("failed","dependency_io_failed",false);
        },
    };
    let mut child = match Command::new(&adapter.binary).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn() {
        Ok(c) => c,
        Err(error) => {
            let report=observation.native_failure("dependency_spawn_failed","Adapter process could not be started",&error,Default::default());
            let reports=observation.finish(false,serde_json::json!({"started":false}));
            let mut result=output::failure("failed","dependency_spawn_failed",false);
            result["dependencies"]=serde_json::json!([reports.observation_ref]);
            if let Ok(id)=report {result["causes"]=serde_json::json!([id]);}return result;
        },
    };
    let mut native_causes=Vec::new();
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let mut err_eof = false;
    let mut bytes = Vec::new();
    let mut sent = 0;
    let mut eof = false;
    let ready = nonblocking(stdin.as_ref().unwrap().as_raw_fd()).and_then(|_| nonblocking(stdout.as_raw_fd())).and_then(|_| nonblocking(stderr.as_raw_fd()));
    let pipes_ready=ready.is_ok();
    let mut stop=match ready {Ok(())=>None,Err(error)=>{native(&mut observation,&mut native_causes,"configure_pipes",&error);Some(("failed","dependency_io_failed"))}};
    while stop.is_none() {
        // Drain nonblocking output first, including the reply on a late signal.
        let mut progress = false;
        let mut buf = [0; 8192];
        match stdout.read(&mut buf) {
            Ok(0) => eof = true,
            Ok(n) => {
                if bytes.len() + n > protocol::interfaces::runtime_gate::REPLY_BYTES { stop = Some(("limit", "dependency_response_limit")); break; }
                bytes.extend_from_slice(&buf[..n]);
                progress = true;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
            Err(error) => { native(&mut observation,&mut native_causes,"read_stdout",&error);stop = Some(("failed", "dependency_io_failed")); break; }
        }
        match stderr.read(&mut buf) {
            Ok(0) => err_eof = true,
            Ok(n) => {
                observation.stderr_bytes(&buf[..n]); progress=true;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => (),
            Err(error) => {native(&mut observation,&mut native_causes,"read_stderr",&error);stop=Some(("failed","dependency_io_failed")); break; }
        }
        let done = match exited(&child) {
            Ok(done) => done,
            Err(error) => { native(&mut observation,&mut native_causes,"observe_exit",&error);stop = Some(("failed", "dependency_io_failed")); break; }
        };
        if eof && err_eof && done { break; }
        if cancelled() { stop = Some(("cancelled", "cancelled")); break; }
        if let Some(pipe) = &mut stdin {
            match pipe.write(&adapter.request[sent..]) {
                Ok(0) => {native(&mut observation,&mut native_causes,"write_stdin",&io::Error::new(io::ErrorKind::WriteZero,"adapter input accepted zero bytes")); stop = Some(("failed", "dependency_io_failed")); break; }
                Ok(n) => { progress = true; sent += n; if sent == adapter.request.len() { stdin = None; } }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(error) => { native(&mut observation,&mut native_causes,"write_stdin",&error);stop = Some(("failed", "dependency_io_failed")); break; }
            }
        }
        let mut fds = [
            libc::pollfd { fd: stdout.as_raw_fd(), events: if eof { 0 } else { libc::POLLIN }, revents: 0 },
            libc::pollfd { fd: stdin.as_ref().map_or(-1, |p| p.as_raw_fd()), events: libc::POLLOUT, revents: 0 },
        ];
        // EOF descriptors cause HUP wakeups, so disable them to avoid a busy loop.
        if eof { fds[0].fd = -1; }
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, if progress { 0 } else { 10 }) };
        if n<0{let error=io::Error::last_os_error();if error.kind()!=io::ErrorKind::Interrupted{native(&mut observation,&mut native_causes,"poll_adapter",&error);stop=Some(("failed","dependency_io_failed"));}}
    }
    drop(stdin);
    let settlement=cleanup(&mut child,&mut observation,&mut native_causes);
    // Drain the captured stream after termination as well; killing the child is
    // not EOF and does not authorize discarding already emitted reports.
    let until=Instant::now()+Duration::from_secs(CLEANUP_SECONDS);
    while pipes_ready && !err_eof && Instant::now()<until {
        let mut buf=[0u8;8192];
        match stderr.read(&mut buf) {
            Ok(0)=>err_eof=true,Ok(n)=>observation.stderr_bytes(&buf[..n]),
            Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{std::thread::sleep(Duration::from_millis(1));},
            Err(e)=>{native(&mut observation,&mut native_causes,"drain_stderr",&e);break;},
        }
    }
    if !err_eof{native(&mut observation,&mut native_causes,"drain_stderr",&io::Error::new(io::ErrorKind::TimedOut,"adapter stderr EOF unconfirmed"));}
    drop(stdout);drop(stderr);
    if stop.is_some()||settlement.as_ref().map_or(true,|s|!s.success()){observation.mark_abnormal();}
    let helper=observation.finish(err_eof,serde_json::json!({"started":true,"exit_code":settlement.as_ref().ok().and_then(|s|s.code()),"settled":settlement.is_ok()}));

    let source_end = if eof { protocol::report::EndedBy::Eof } else {
        match stop.map(|(_, code)| code) {
            Some("dependency_response_limit") => protocol::report::EndedBy::SourceLimit,
            Some("cancelled" | "dependency_timeout") => protocol::report::EndedBy::Cancelled,
            _ => protocol::report::EndedBy::Unavailable,
        }
    };
    let context=mrc_reporting::Reporter::new(COMPONENT,env!("CARGO_PKG_VERSION")).context(Some(call.trace_id),None,None);
    let gate=protocol::codec::decode_detailed::<protocol::interfaces::runtime_gate::Reply>(&bytes,protocol::interfaces::runtime_gate::REPLY_BYTES)
        .and_then(|reply|if bytes.last()==Some(&b'\n')&&!bytes[..bytes.len()-1].contains(&b'\n')&&reply.id==adapter.id{Ok(reply)}else{Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("Gate reply framing or correlation mismatch")))})
        .map_err(|error|{if !bytes.is_empty(){if let Ok(id)=context.rejected_product(helper.observation_ref.clone(),&error,Some((&bytes,source_end.clone()))){native_causes.push(id);}}}).ok();
    let result=(|| {
    if settlement.is_err(){return output::failure("failed","dependency_cleanup_uncertain",true);}
    if let Some((status,code))=stop {if gate.is_none(){return output::failure(status,code,true);}}
    if (stop.is_none() && !settlement.unwrap().success()) || helper.reporting_state!=protocol::observation::ReportingState::Valid || helper.terminal_summary.is_some(){return output::failure("failed","runtime_gate_failed",true);}
    let Some(gate)=gate else{return output::failure("failed","dependency_response_invalid",true);};
    use base64::Engine;
    let bytes=base64::engine::general_purpose::STANDARD.decode(&gate.stdout_base64).expect("validated base64");
    let exit = gate.process.exit_code;
    let records = call.failure(gate.observed_reports.as_ref(), exit);
    let terminal_failure = gate.failure.is_none() && exit == Some(1) && matches!(&records, Ok(Some(_)));
    let confirmed=if bytes.is_empty(){None}else{match call.validate(&bytes, terminal_failure){
        Ok(value)=>value,Err(error)=>{
            let reference=gate.observed_reports.as_ref().map(|r|r.observation_ref.clone()).unwrap_or_else(||helper.observation_ref.clone());
            if let Ok(id)=context.rejected_product(reference,&error,Some((&bytes,if gate.process.stdout_eof {protocol::report::EndedBy::Eof}else{protocol::report::EndedBy::Unavailable}))){native_causes.push(id);}None
        },
    }};
    if let Some(f)=gate.failure {
        let mut result=output::failure("failed","runtime_gate_failed",f.effects_uncertain);
        if let Some(id)=f.report_id {result["causes"]=serde_json::json!([id]);}
        if let Some(reply)=confirmed {if let Some(v)=reply.get("result"){result["result"]=v.clone();}}return result;
    }
    let records = match records {
        Ok(records)=>records,
        Err(()) => {
            let mut failure = output::failure("failed", "dependency_diagnostics_invalid", call.may_write());
            // Contradictory settlement does not erase an independently validated
            // acknowledgement. Keep it as partial evidence, never as cancellation.
            if let Some(reply) = &confirmed {
                if let Some(result) = reply.get("result") { failure["result"] = result.clone(); }
            }
            return failure;
        },
    };
    // A terminal record cannot establish cancellation for a different activity's
    // product. Preserve independently validated publication receipts as evidence.
    if !bytes.is_empty() && protocol::codec::decode::<protocol::component::Product<Value>>(&bytes, MAX_RESPONSE+1)
        .map_or(true,|p|p.trace_id!=call.trace_id || p.request_id.as_deref()!=call.correlation.as_deref()) {
        let mut failure=output::failure("failed","dependency_response_invalid",call.may_write());
        if let Some(record)=&records { if let Some(result)=record.get("result") {failure["result"]=result.clone();} }
        return failure;
    }
    if exit!=Some(0) {
        if let Some(records)=records { return records; }
        let mut failure = output::failure("failed", "dependency_session_failed", call.may_write() && confirmed.is_none());
        if let Some(reply)=confirmed { if let Some(result)=reply.get("result") { failure["result"]=result.clone(); } }
        return failure;
    }
    if records.is_some() { return output::failure("failed", "dependency_response_invalid", call.may_write()); }
    confirmed.unwrap_or_else(||output::failure("failed", "dependency_response_invalid", call.may_write()))
    })();
    let annotate=|mut result:Value| {
        if result["status"]!="completed" {
            if !native_causes.is_empty(){let ids=result.as_object_mut().unwrap().entry("causes").or_insert_with(||serde_json::json!([]));ids.as_array_mut().unwrap().extend(native_causes.iter().map(|id|serde_json::json!(id)));}
            let dependencies=result.as_object_mut().expect("internal result").entry("dependencies").or_insert_with(||serde_json::json!([]));
            dependencies.as_array_mut().expect("references").push(serde_json::json!(helper.observation_ref));
        }
        result
    };
    annotate(result)
}
