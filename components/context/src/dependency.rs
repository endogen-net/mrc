//! One bounded, directly spawned executable exchange. No shell or retry.
use std::{io::{Read, Write}, os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Stdio}, time::{Duration, Instant}};
use serde_json::{Value, json};
#[cfg(test)]
use std::process::Command;
use mrc_discovery_protocol::message::ErrorOutcome;
#[cfg(test)]
use mrc_discovery_protocol::validation::Validate;
use crate::{contract::Outcome, domain::Source, session::Cancellation};

const TERM_GRACE: Duration = Duration::from_secs(2);
const REAP_GRACE: Duration = Duration::from_secs(1);

fn nonblocking(fd: libc::c_int) -> Result<(), Outcome> {
    // These pipes are exclusively owned and closed after the exchange. Unlike
    // caller stdin/stdout, their old flags must not be restored after closure.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(invalid().native(std::io::Error::last_os_error()));
    }
    Ok(())
}
fn invalid() -> Outcome { Outcome::failed("source_protocol_invalid", "Dependency reply violates its public contract") }
fn group_exists(id: i32) -> bool {
    unsafe { libc::kill(-id, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
}
// Observation pins the leader PID until all group signalling is finished.
// Once reaping starts (or ownership cannot be established), never signal again.
#[derive(PartialEq)]
enum Ownership { Unreaped, Settled, Uncertain }
struct Process { child: Child, ownership: Ownership, faults:Vec<(&'static str,std::io::Error)> }
impl Process {
    fn exited(&mut self) -> Result<bool, Outcome> {
        assert!(self.ownership == Ownership::Unreaped);
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let n = unsafe { libc::waitid(libc::P_PID, self.child.id(), &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
        if n < 0 {
            let error=std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted { return Ok(false); }
            self.faults.push(("observe_exit",error));self.ownership = Ownership::Uncertain;
            return Err(Outcome::uncertain("cleanup_failed", "Owned dependency identity could not be confirmed"));
        }
        Ok(unsafe { info.si_pid() } != 0)
    }
    fn finish(&mut self) -> Result<std::process::ExitStatus, Outcome> {
        assert!(self.ownership == Ownership::Unreaped);
        let group = self.child.id() as i32;
        let n = unsafe { libc::kill(-group, libc::SIGKILL) };
        let signal_error=(n!=0).then(std::io::Error::last_os_error);
        let signal_ok=signal_error.as_ref().is_none_or(|e|e.raw_os_error()==Some(libc::ESRCH));
        if !signal_ok{self.faults.push(("kill_group",signal_error.unwrap()));}
        // Disarm before the first reap, including failed/interrupted waits.
        self.ownership = Ownership::Uncertain;
        let until = Instant::now() + REAP_GRACE;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    // This is only a read; no subsequent signal uses the released ID.
                    if signal_ok && !group_exists(group) {
                        self.ownership = Ownership::Settled;
                        return Ok(status);
                    }
                    break;
                },
                Err(error) => {self.faults.push(("reap_child",error));break;},
                _ if Instant::now() >= until => break,
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        Err(Outcome::uncertain("cleanup_failed", "Owned dependency cleanup could not be confirmed"))
    }
    fn report_faults(&mut self,observer:&mut mrc_invocation::observation::Observation)->Vec<String>{
        self.faults.drain(..).filter_map(|(phase,error)|observer.native_failure("cleanup_failed","Dependency process ownership operation failed",&error,json!({"phase":phase}).as_object().unwrap().clone()).ok()).collect()
    }

    fn cleanup(&mut self) -> bool {
        match self.ownership {
            Ownership::Settled => return true,
            Ownership::Uncertain => return false,
            Ownership::Unreaped => (),
        }
        if unsafe { libc::kill(-(self.child.id() as i32), libc::SIGTERM) }<0{
            let error=std::io::Error::last_os_error();if error.raw_os_error()!=Some(libc::ESRCH){self.faults.push(("signal_group",error));}
        }
        let until = Instant::now() + TERM_GRACE;
        while Instant::now() < until {
            match self.exited() {
                Ok(true) => break,
                Err(_) => return false,
                Ok(false) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        self.finish().is_ok()
    }
}

// Keep wire operation, capture bound and the two independent deadlines explicit
// at this single adapter entry instead of introducing an exchange framework.
#[allow(clippy::too_many_arguments)]
pub fn exchange(source: &Source, protocol: &str, operation: &str, input: Value,
    reply_limit: usize, source_deadline: Option<Instant>, build_deadline: Option<Instant>,
    cancellation: &Cancellation, trace_id: mrc_discovery_protocol::correlation::TraceId, output_targets:&[mrc_discovery_protocol::output::Target]) -> Result<(Value, usize), Outcome> {
    if cancellation.requested() { return Err(Outcome::cancelled()); }
    let value=json!({"trace_id":trace_id,"output_targets":output_targets,"protocol":"mrc-component","version":1,"operation":operation,"input":input,"config":{"database_path":source.database},"request_id":mrc_reporting::fresh_id()});
    match protocol {
     "mrc-state"=>{mrc_discovery_protocol::interfaces::state::Request::parse(value.clone()).map_err(|_|invalid())?;},
     "mrc-policy"=>{mrc_discovery_protocol::interfaces::policy::Request::parse(value.clone()).map_err(|_|invalid())?;},
     "mrc-understanding"=>{mrc_discovery_protocol::interfaces::understanding::Request::parse(value.clone()).map_err(|_|invalid())?;},
     _=>return Err(invalid()),
    }
    exchange_request(&source.command, &source.args, source.ssh.as_ref(), protocol, value, reply_limit, source_deadline, build_deadline, cancellation, trace_id)
}

#[allow(clippy::too_many_arguments)]
fn exchange_request(command:&str,args:&[String],ssh:Option<&mrc_discovery_protocol::interfaces::ssh::Connection>,protocol:&str,value:Value,
    reply_limit:usize,source_deadline:Option<Instant>,build_deadline:Option<Instant>,cancellation:&Cancellation,
    trace_id:mrc_discovery_protocol::correlation::TraceId)->Result<(Value,usize),Outcome> {
    if cancellation.requested() {return Err(Outcome::cancelled());}
    let publication=protocol=="mrc-understanding" && value["operation"]=="publish";
    let mut request=serde_json::to_vec(&value).map_err(|_|invalid())?;
    let request_limit=match protocol {"mrc-state"=>128*1024*1024,"mrc-run"=>mrc_discovery_protocol::interfaces::run::INPUT_LIMIT,_=>1024*1024};
    if request.len()>request_limit {return Err(Outcome::limit("source_limit","Dependency request exceeds its declared bound"));}
    request.push(b'\n');
    let request_id=value.get("request_id").and_then(Value::as_str).map(str::to_owned);
    let mut observer=mrc_invocation::observation::for_request("mrc-context",env!("CARGO_PKG_VERSION"),mrc_discovery_protocol::error_store::Expected {
        executable:Some(command.into()),component:Some(protocol.into()),operation:value["operation"].as_str().map(str::to_owned),trace_id:Some(trace_id),request_id:request_id.clone(),
    },ssh.is_some()).map_err(|e|Outcome::failed("source_start_failed","Observation configuration failed").native(e))?;
    let reference=observer.reference();
    let mut command=match mrc_invocation::command(std::path::Path::new(command),args,ssh,None) {
        Ok(command)=>command,Err(error)=>{observer.mark_abnormal();observer.finish(true,json!({"spawned":false}));return Err(invalid().native(std::io::Error::other(error)).dependency(reference));}
    };
    let child=match command.process_group(0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(child)=>child,Err(error)=>{observer.mark_abnormal();observer.finish(true,json!({"spawned":false}));return Err(Outcome::failed("source_start_failed","Configured dependency could not be started").native(error).dependency(reference));}
    };
    let mut process=Process {child,ownership:Ownership::Unreaped,faults:Vec::new()};
    let mut stderr=process.child.stderr.take().expect("piped stderr");let mut eof=false;
    let result=communicate(&mut process,&request,reply_limit,source_deadline,build_deadline,cancellation,&mut observer,&mut stderr,&mut eof);
    let unknown=|mut error:Outcome| {if publication {error.uncertain=true;} error};
    match result {
        Ok((bytes,status))=> {
            let _=process.report_faults(&mut observer);
            let observed=observer.finish(eof,json!({"spawned":true,"exit_code":status.code(),"settled":true}));
            if mrc_invocation::transport_lost(ssh,status.code()) {
                return Err(Outcome::uncertain("source_failed","SSH exchange ended without confirmed remote settlement").dependency(reference));
            }
            let terminal=observed.terminal_for(protocol,trace_id,request_id.as_deref(),status.code()).map_err(|_|unknown(invalid()).dependency(reference.clone()))?;
            if let Some(terminal)=terminal {
                let mut failure=if terminal.settlement.is_some() || (publication&&terminal.outcome==ErrorOutcome::DeliveryFailed) {
                    Outcome::uncertain("source_failed","Dependency reported uncertain completion")
                }else if publication&&terminal.code=="conflict" {Outcome::failed("conflict","Understanding changed before publication; current revision remains accepted")
                }else if terminal.outcome==ErrorOutcome::Limit {Outcome::limit("source_limit","Dependency reported a limit")
                }else if terminal.outcome==ErrorOutcome::Cancelled {Outcome::cancelled()
                }else {Outcome::failed("source_failed","Dependency reported failure")};
                failure.causes.push(terminal.report_id.clone());return Err(failure.dependency(reference));
            }
            let size=bytes.len()-1;
            let context=mrc_reporting::Reporter::new("mrc-context",env!("CARGO_PKG_VERSION")).context(Some(trace_id),None,None);
            let product=mrc_discovery_protocol::codec::decode_detailed::<mrc_discovery_protocol::component::Product<Value>>(&bytes[..size],size)
                .and_then(|product|if product.trace_id==trace_id&&product.request_id.as_deref()==request_id.as_deref(){Ok(product)}else{Err(mrc_discovery_protocol::codec::DecodeError::Validation(mrc_discovery_protocol::validation::Invalid("dependency correlation mismatch")))});
            let result=match product{Ok(product)=>product.result,Err(error)=>{
                let mut failure=unknown(invalid()).dependency(reference.clone());
                if let Ok(id)=context.rejected_product(reference,&error,Some((&bytes[..size],mrc_discovery_protocol::report::EndedBy::Eof))){failure.causes.push(id);}
                return Err(failure);
            }};
            if !publication {
                if cancellation.requested() {return Err(Outcome::cancelled());}
                if build_deadline.is_some_and(|end| Instant::now() >= end) {return Err(Outcome::limit("build_timeout","Build deadline exceeded"));}
                if source_deadline.is_some_and(|end| Instant::now() >= end) {return Err(Outcome::limit("source_timeout","Dependency deadline exceeded"));}
            }
            Ok((result,size))
        },
        Err(mut error)=> {
            let settled=process.cleanup();error.causes.extend(process.report_faults(&mut observer));
            // Keep the pipe through settlement and collect bytes already emitted.
            let deadline=Instant::now()+REAP_GRACE;let mut buffer=[0;8192];
            if let Err(failure)=nonblocking(stderr.as_raw_fd()){error.causes.extend(failure.causes);error.facts.insert("cleanup_pipe_configuration".into(),json!(failure.facts));}else{while !eof&&Instant::now()<deadline {match stderr.read(&mut buffer) {
                Ok(0)=>eof=true,Ok(n)=>observer.stderr_bytes(&buffer[..n]),
                Err(e) if e.kind()==std::io::ErrorKind::Interrupted=>(),
                Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>std::thread::sleep(Duration::from_millis(5)),
                Err(e)=>{let _=observer.native_failure("subprocess_read_failed","Dependency stderr read failed",&e,Default::default());break;}
            }}}
            observer.mark_abnormal();let observed=observer.finish(eof,json!({"spawned":true,"settled":settled}));
            if let Some(terminal)=observed.terminal_summary {error.causes.push(terminal.report_id);}
            if !settled||ssh.is_some() {error.uncertain=true;error.status=crate::contract::Status::Failed;}
            Err(unknown(error).dependency(reference))
        },
    }
}

fn communicate(process: &mut Process, request: &[u8], limit: usize, source_deadline: Option<Instant>,
    build_deadline: Option<Instant>, cancellation: &Cancellation, observer:&mut mrc_invocation::observation::Observation, stderr:&mut std::process::ChildStderr, err_eof:&mut bool) -> Result<(Vec<u8>, std::process::ExitStatus), Outcome> {
    let child = &mut process.child;
    let mut stdin = Some(child.stdin.take().expect("piped stdin"));
    let mut stdout = child.stdout.take().expect("piped stdout");
    nonblocking(stdin.as_ref().unwrap().as_raw_fd())?;
    nonblocking(stdout.as_raw_fd())?;
    nonblocking(stderr.as_raw_fd())?;
    let mut written = 0;
    let mut output = Vec::new();
    let mut out_eof = false;
    let mut newline_seen = false;
    let mut buffer = [0; 8192];
    loop {
        if cancellation.requested() { return Err(Outcome::cancelled()); }
        if build_deadline.is_some_and(|end| Instant::now() >= end) { return Err(Outcome::limit("build_timeout", "Build deadline exceeded")); }
        if source_deadline.is_some_and(|end| Instant::now() >= end) { return Err(Outcome::limit("source_timeout", "Dependency deadline exceeded")); }
        if let Some(pipe) = stdin.as_mut() {
            match pipe.write(&request[written..]) {
                Ok(0) => return Err(invalid().native(std::io::Error::new(std::io::ErrorKind::WriteZero,"dependency stdin write returned zero"))),
                Ok(n) => { written += n; if written == request.len() { stdin = None; } },
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => (),
                Err(e) => return Err(invalid().native(e)),
            }
        }
        if !out_eof {
            match stdout.read(&mut buffer) {
                Ok(0) => out_eof = true,
                Ok(n) => {
                    if n > limit.saturating_add(1).saturating_sub(output.len()) {
                        return Err(Outcome::limit("source_limit", "Dependency output exceeds the declared or aggregate byte bound"));
                    }
                    if newline_seen { return Err(invalid()); }
                    if let Some(newline) = buffer[..n].iter().position(|b| *b == b'\n') {
                        if newline != n - 1 { return Err(invalid()); }
                        newline_seen = true;
                    }
                    if output.len() + n > output.capacity() {
                        let capacity = (output.capacity().max(8192) * 2).min(limit + 1);
                        output.reserve_exact(capacity.max(output.len() + n) - output.len());
                    }
                    output.extend_from_slice(&buffer[..n]);
                },
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => (),
                Err(e) => return Err(invalid().native(e)),
            }
        }
        if !*err_eof {
            match stderr.read(&mut buffer) {
                Ok(0) => *err_eof = true,
                Ok(n) => {
                    observer.stderr_bytes(&buffer[..n]);
                },
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => (),
                Err(e) => return Err(invalid().native(e)),
            }
        }
        // Wait for pipe closure before reaping; lingering owned descendants are
        // stopped on deadline, rather than abandoned after the leader exits.
        if out_eof && *err_eof && process.exited()? {
            let status = process.finish()?;
            if written != request.len() { return Err(invalid()); }
            if status.success() && (output.last() != Some(&b'\n') || output.len() == 1) { return Err(invalid()); }
            return Ok((output, status));
        }
        let mut fds = [
            libc::pollfd { fd:stdin.as_ref().map_or(-1, |p| p.as_raw_fd()), events:libc::POLLOUT, revents:0 },
            libc::pollfd { fd:if out_eof { -1 } else { stdout.as_raw_fd() }, events:libc::POLLIN, revents:0 },
            libc::pollfd { fd:if *err_eof { -1 } else { stderr.as_raw_fd() }, events:libc::POLLIN, revents:0 },
        ];
        let result = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 10) };
        if result < 0 {let error=std::io::Error::last_os_error();if error.kind()!=std::io::ErrorKind::Interrupted{return Err(invalid().native(error));}}
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    #[test]
    fn observation_keeps_exited_leader_unreaped_until_group_control_finishes() {
        let child = Command::new("/bin/true").process_group(0).spawn().unwrap();
        let mut process = Process { child, ownership: Ownership::Unreaped,faults:Vec::new() };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !process.exited().unwrap_or_else(|_| panic!("owned exit observation failed")) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        // Repeated non-reaping observation still owns the same zombie PID.
        assert!(process.exited().unwrap_or_else(|_| panic!("owned exit observation failed")));
        assert!(group_exists(process.child.id() as i32));
        assert!(process.finish().unwrap_or_else(|_| panic!("owned cleanup failed")).success());
        assert!(process.ownership == Ownership::Settled);
        assert!(process.cleanup()); // Settled owners never signal again.
    }
    #[test]
    fn lost_ownership_does_not_attempt_group_cleanup() {
        let mut child = Command::new("/bin/true").process_group(0).spawn().unwrap();
        child.wait().unwrap();
        let mut process = Process { child, ownership: Ownership::Unreaped,faults:Vec::new() };
        assert!(process.exited().is_err());
        assert!(process.ownership == Ownership::Uncertain);
        assert!(!process.cleanup());
    }
}

#[cfg(test)]
mod remote_settlement_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn interrupted_remote_exchange_is_uncertain_but_local_timeout_is_settled() {
        let path=std::env::temp_dir().join(format!("mrc-context-ssh-{}-{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        // A protocol-safe SSH launcher stand-in. No network or remote effects.
        std::fs::write(&path,b"#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
        std::fs::set_permissions(&path,std::fs::Permissions::from_mode(0o700)).unwrap();
        let ssh=mrc_discovery_protocol::interfaces::ssh::Connection {
            ssh_binary:path.clone(),destination:"fixture".into(),config_file:"/dev/null".into() };
        let trace="12345678-1234-4234-8234-123456789abc".parse().unwrap();
        for remote in [false,true] {
            let result=exchange_request("/bin/sleep",&["30".into()],remote.then_some(&ssh),"mrc-state",
                json!({}),1024,Some(Instant::now()+Duration::from_millis(30)),None,&Cancellation::new(false),trace);
            let error=result.err().expect("deadline stops dependency");
            assert_eq!(error.code,"source_timeout");
            assert_eq!(error.uncertain,remote);
            assert_eq!(error.status_name(),if remote {"failed"} else {"limit"});
            assert!(!error.message.contains("no operational resources remain"));
            error.record(Some("fixture"),Some(trace),1).validate().unwrap();
        }
        // No spawned SSH process means no invented remote uncertainty.
        let error=exchange_request("/bin/sleep",&[],Some(&ssh),"mrc-state",json!({}),1024,None,None,
            &Cancellation::new(true),trace).err().unwrap();
        assert!(!error.uncertain);
        let started=path.with_extension("started");
        std::fs::write(&path,format!("#!/bin/sh\n: > '{}'\nexec /bin/sleep 30\n",started.display())).unwrap();
        let cancel=Cancellation::new(false);
        let trigger=cancel.clone();let signal=started.clone();
        let thread=std::thread::spawn(move || {
            let until=Instant::now()+Duration::from_secs(2);
            while !signal.exists() {
                assert!(Instant::now()<until,"launcher did not start");
                std::thread::sleep(Duration::from_millis(5));
            }
            trigger.request();
        });
        let error=exchange_request("/bin/sleep",&[],Some(&ssh),"mrc-state",json!({}),1024,
            Some(Instant::now()+Duration::from_secs(3)),None,&cancel,trace).err().unwrap();
        thread.join().unwrap();
        assert_eq!(error.code,"cancelled");
        assert!(error.uncertain);
        assert_eq!(error.status_name(),"failed");
        error.record(Some("fixture"),Some(trace),1).validate().unwrap();
        std::fs::remove_file(started).unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
