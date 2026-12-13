//! Own one bounded Git process, its pipes and process-group settlement.
use mrc_wire_files::tool_git::*;
use protocol::message::ErrorCode as Code;
use std::{io::{self, Read}, os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Command, Stdio}, time::{Duration, Instant}};
#[derive(Debug)]
pub struct Error {pub code: Code, pub uncertain: bool,pub facts:serde_json::Map<String,serde_json::Value>,pub prior:Vec<Error>}
impl Error {pub fn new(code: Code) -> Self {Self {code, uncertain:false,facts:Default::default(),prior:Vec::new()}}
 pub(crate) fn native(mut self,error:io::Error,phase:&str)->Self{self.facts.extend(mrc_reporting::io_facts(&error));self.facts.insert("phase".into(),serde_json::json!(phase));self}
 pub fn report(&self,context:&mrc_reporting::Context)->io::Result<String>{let mut causes=Vec::new();for error in &self.prior {causes.push(error.report(context)?);}let mut header=context.header(mrc_reporting::report::Level::Error,mrc_reporting::report::Disposition::Observation,self.code.as_str(),"Git process boundary failed",self.facts.clone())?;if !causes.is_empty(){header.causes=Some(causes);}Ok(context.emit(header)?.id().into())}
}
pub type Result<T> = std::result::Result<T, Error>;
pub struct Captured {pub exit: i32, pub stdout: Vec<u8>, pub stderr: Vec<u8>}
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
fn cleanup(child:&mut Child)->Result<std::process::ExitStatus>{
 let n=unsafe{libc::kill(-(child.id()as i32),libc::SIGKILL)};
 let signal=if n==0{None}else{let native=io::Error::last_os_error();if native.raw_os_error()==Some(libc::ESRCH){None}else{Some(Error::new(Code::DependencyCleanupUncertain).native(native,"signal_process_group"))}};
 let deadline=Instant::now()+Duration::from_secs(CLEANUP_SECONDS);
 loop {match child.try_wait(){
  Ok(Some(status))=>return match signal{None=>Ok(status),Some(mut error)=>{error.uncertain=true;Err(error)}},
  Ok(None)if Instant::now()<deadline=>std::thread::sleep(Duration::from_millis(10)),
  result=>{let error=match result{Err(error)=>error,_=>io::Error::new(io::ErrorKind::TimedOut,"Git child settlement deadline")};let mut failure=Error::new(Code::DependencyCleanupUncertain).native(error,"reap_git");failure.uncertain=true;if let Some(prior)=signal{failure.prior.push(prior);}return Err(failure);}
 }}
}

fn drain(pipe: &mut impl Read, bytes: &mut Vec<u8>, max: usize, eof: &mut bool) -> Result<()> {
    let mut buf = [0; 8192];
    match pipe.read(&mut buf) {
        Ok(0) => *eof = true,
        Ok(n) => {bytes.extend_from_slice(&buf[..n]);if bytes.len()>max {return Err(Error::new(Code::OutputLimit));}},
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => (),
        Err(error) => return Err(Error::new(Code::DependencyIoFailed).native(error,"read_git_pipe")),
    } Ok(())
}
pub fn run(cfg: &Config, args: &[String], stop: &dyn Fn() -> bool) -> Result<Captured> {
    run_with_input(cfg,args,stop,Stdio::null())
}
pub(crate) fn run_with_input(cfg: &Config, args: &[String], stop: &dyn Fn() -> bool, input:Stdio) -> Result<Captured> {
    if stop() {return Err(Error::new(Code::Cancelled));}
    let mut child = Command::new(&cfg.git_binary).args([
        "--no-pager", "--no-optional-locks", "--literal-pathspecs",
        "-c", "core.fsmonitor=false", "-c", "core.untrackedCache=false",
        "-c", "color.ui=false", "-c", "diff.relative=false", "-c", "status.relativePaths=false", "-c", "core.hooksPath=/dev/null",
        "-c", "diff.external=", "-c", "log.showSignature=false",
    ]).args(args).current_dir(&cfg.cwd.0).env_clear()
        .env("PATH", "/usr/bin:/bin").env("LC_ALL", "C.UTF-8")
        .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0").env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_PAGER", "cat").env("GIT_ATTR_NOSYSTEM", "1")
        .stdin(input).stdout(Stdio::piped()).stderr(Stdio::piped())
        .process_group(0).spawn().map_err(|error|{let mut failure=Error::new(Code::DependencySpawnFailed).native(error,"spawn_git");failure.facts.extend(serde_json::json!({"executable":cfg.git_binary,"cwd":cfg.cwd.0,"arguments":args}).as_object().unwrap().clone());failure})?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let mut out = Vec::new(); let mut err = Vec::new();
    let mut out_eof = false; let mut err_eof = false;
    let result = (|| {
        nonblocking(stdout.as_raw_fd()).and_then(|_| nonblocking(stderr.as_raw_fd()))
            .map_err(|error| Error::new(Code::DependencyIoFailed).native(error,"configure_or_observe_git"))?;
        let deadline = Instant::now() + Duration::from_secs(cfg.timeout_seconds);
        loop {
            drain(&mut stdout, &mut out, MAX_OUTPUT, &mut out_eof)?;
            drain(&mut stderr, &mut err, 16384, &mut err_eof)?;
            let done = exited(&child).map_err(|error| Error::new(Code::DependencyIoFailed).native(error,"configure_or_observe_git"))?;
            if done && out_eof && err_eof {return Ok(());}
            if stop() {return Err(Error::new(Code::Cancelled));}
            if Instant::now() >= deadline {return Err(Error::new(Code::DependencyTimeout));}
            let mut fds = [
                libc::pollfd {fd:if out_eof {-1} else {stdout.as_raw_fd()}, events:libc::POLLIN, revents:0},
                libc::pollfd {fd:if err_eof {-1} else {stderr.as_raw_fd()}, events:libc::POLLIN, revents:0},
            ];
            let n = unsafe {libc::poll(fds.as_mut_ptr(), 2, 10)};
            if n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return Err(Error::new(Code::DependencyIoFailed).native(io::Error::last_os_error(),"poll_git_pipes"));
            }
        }
    })();
    drop(stdout); drop(stderr);
    let status=cleanup(&mut child);
    let failure=match (result,status){(Ok(()),Ok(status))=>{
        if let Some(exit)=status.code(){return Ok(Captured {exit,stdout:out,stderr:err});}
        let mut error=Error::new(Code::DependencySessionFailed);use std::os::unix::process::ExitStatusExt;error.facts.insert("signal".into(),serde_json::json!(status.signal()));error
    },(Err(error),Ok(_))=>error,(result,Err(mut cleanup))=>{if let Err(primary)=result{cleanup.prior.push(primary);}cleanup}};
    let mut failure=failure;failure.facts.extend(serde_json::json!({"executable":cfg.git_binary,"cwd":cfg.cwd.0,"arguments":args,"stdout":crate::repository::bytes(&out),"stderr":crate::repository::bytes(&err),"stdout_eof":out_eof,"stderr_eof":err_eof}).as_object().unwrap().clone());Err(failure)
}
