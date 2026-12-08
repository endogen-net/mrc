//! Exclusive shell-process ownership. Group control ends BEFORE any reaping.
use nix::{
    errno::Errno,
    sys::{
        signal::{Signal, killpg},
        wait::{Id, WaitPidFlag, WaitStatus, waitid},
    },
    unistd::Pid,
};
use std::{
    io,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};

// Only this adapter may observe/signal/reap the child. In particular, no other
// task polls Child::wait/try_wait while WNOWAIT observation pins the group ID.
trait Backend {
    fn exited(&mut self) -> Result<bool, Errno>;
    fn kill_group(&mut self) -> Result<(), Errno>;
    fn kill_child(&mut self) -> io::Result<()>;
    async fn reap(&mut self) -> io::Result<ExitStatus>;
}
struct Shell {
    child: Child,
    pgid: Pid,
}
impl Backend for Shell {
    fn exited(&mut self) -> Result<bool, Errno> {
        match waitid(
            Id::Pid(self.pgid),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT | WaitPidFlag::WNOHANG,
        )? {
            WaitStatus::StillAlive => Ok(false),
            WaitStatus::Exited(_, _) | WaitStatus::Signaled(_, _, _) => Ok(true),
            _ => unreachable!("WEXITED observation returned a non-exit status"),
        }
    }
    fn kill_group(&mut self) -> Result<(), Errno> {
        killpg(self.pgid, Signal::SIGKILL)
    }
    fn kill_child(&mut self) -> io::Result<()> {
        self.child.start_kill()
    }
    async fn reap(&mut self) -> io::Result<ExitStatus> {
        self.child.wait().await
    }
}
#[derive(PartialEq)]
enum Ownership {
    Unreaped,
    // No more signals, even if wait fails or is interrupted.
    ReapOnly(Result<(), &'static str>),
    Lost,
}
struct Owner<B: Backend> {
    backend: B,
    reporting:mrc_reporting::Context,
    ownership: Ownership,
}
impl<B: Backend> Owner<B> {
    fn native(&self,phase:&str,error:&io::Error){let mut facts=mrc_reporting::io_facts(error);facts.insert("phase".into(),serde_json::json!(phase));let _=self.reporting.error("shell_process_failed","Shell process control failed",facts,None,false);}
    async fn exited(&mut self) -> Result<(), &'static str> {
        loop {
            assert!(self.ownership == Ownership::Unreaped);
            match self.backend.exited() {
                Ok(true) => return Ok(()),
                Ok(false) | Err(Errno::EINTR) => {}
                Err(error) => {
                    self.native("observe_shell_exit",&io::Error::from_raw_os_error(error as i32));
                    // An observation error (especially ECHILD) cannot establish
                    // that the numeric identity is still ours. Do not signal it.
                    self.ownership = Ownership::Lost;
                    return Err("process_ownership_uncertain");
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    fn cleanup(&mut self) -> Result<(), &'static str> {
        match self.ownership {
            Ownership::Lost => return Err("process_ownership_uncertain"),
            Ownership::ReapOnly(result) => return result,
            Ownership::Unreaped => {}
        }
        // Disarm synchronously, before either a wait attempt or Drop can occur.
        self.ownership = Ownership::ReapOnly(Ok(()));
        let result = match self.backend.kill_group() {
            Ok(()) => Ok(()),
            Err(error) => {
                // Still unreaped: safely stop the initial child even if collective
                // cleanup failed. Reaping cannot prove descendant cleanup then.
                let child = self.backend.kill_child();
                if error == Errno::ESRCH && child.is_ok() {
                    Ok(()) // Group no longer exists; initial child is stopped too.
                } else {
                    if error!=Errno::ESRCH{self.native("signal_shell_group",&io::Error::from_raw_os_error(error as i32));}
                    if let Err(error)=child{self.native("signal_shell_child",&error);}
                    Err("process_cleanup_uncertain")
                }
            }
        };
        self.ownership = Ownership::ReapOnly(result);
        result
    }
    async fn reap(&mut self) -> Result<ExitStatus, &'static str> {
        if self.ownership == Ownership::Lost {
            return Err("process_ownership_uncertain");
        }
        assert!(
            matches!(self.ownership, Ownership::ReapOnly(_)),
            "cleanup must precede reaping"
        );
        match tokio::time::timeout(Duration::from_secs(3), self.backend.reap()).await {
            Ok(Ok(status)) => Ok(status),
            Ok(Err(error))=>{self.native("reap_shell",&error);Err("process_settlement_uncertain")},
            Err(error)=>{self.native("reap_shell_deadline",&io::Error::new(io::ErrorKind::TimedOut,error));Err("process_settlement_uncertain")},
        }
    }
}
impl<B: Backend> Drop for Owner<B> {
    fn drop(&mut self) {
        // Best effort if the owning future is abandoned before explicit cleanup.
        // Tokio will queue an unreaped Child for reaping on drop, not signal it.
        if self.ownership == Ownership::Unreaped {
            let _ = self.cleanup();
        }
    }
}
pub(super) struct Process(Owner<Shell>);
impl Process {
    pub(super) fn spawn(mut command: Command,reporting:mrc_reporting::Context) -> io::Result<(Self, ChildStdout, ChildStderr)> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            // This owner controls signaling. Child drop only delegates reaping.
            .kill_on_drop(false)
            .spawn()?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let pgid = Pid::from_raw(child.id().expect("spawned shell id") as i32);
        Ok((
            Self(Owner {
                backend: Shell { child, pgid },
                reporting,
                ownership: Ownership::Unreaped,
            }),
            stdout,
            stderr,
        ))
    }
    pub(super) async fn exited(&mut self) -> Result<(), &'static str> {
        self.0.exited().await
    }
    /// Probe only. Reaping ends our authority to signal the numeric ID.
    pub(super) async fn group_gone(&self) -> bool {
        let until = tokio::time::Instant::now() + Duration::from_millis(300);
        loop {
            match killpg(self.0.backend.pgid, None) {
                Err(Errno::ESRCH) => return true,
                Ok(()) | Err(Errno::EINTR) if tokio::time::Instant::now() < until => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                _ => return false,
            }
        }
    }
    pub(super) fn cleanup(&mut self) -> Result<(), &'static str> {
        self.0.cleanup()
    }
    pub(super) async fn reap(&mut self) -> Result<ExitStatus, &'static str> {
        self.0.reap().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, os::unix::process::ExitStatusExt, rc::Rc};
    struct Fake {
        events: Rc<RefCell<Vec<&'static str>>>,
        observe: Result<bool, Errno>,
        group: Result<(), Errno>,
        child_fails: bool,
        wait_fails: bool,
        wait_pending: bool,
    }
    impl Backend for Fake {
        fn exited(&mut self) -> Result<bool, Errno> {
            self.events.borrow_mut().push("observe_wnowait");
            self.observe
        }
        fn kill_group(&mut self) -> Result<(), Errno> {
            self.events.borrow_mut().push("group_signal");
            self.group
        }
        fn kill_child(&mut self) -> io::Result<()> {
            self.events.borrow_mut().push("child_signal");
            if self.child_fails {
                Err(io::Error::other("kill"))
            } else {
                Ok(())
            }
        }
        async fn reap(&mut self) -> io::Result<ExitStatus> {
            self.events.borrow_mut().push("reap");
            if self.wait_pending {
                std::future::pending::<()>().await;
            }
            if self.wait_fails {
                Err(io::Error::other("wait"))
            } else {
                Ok(ExitStatus::from_raw(7 << 8))
            }
        }
    }
    fn owner() -> (Owner<Fake>, Rc<RefCell<Vec<&'static str>>>) {
        let events = Rc::new(RefCell::new(vec![]));
        (
            Owner {
                reporting:mrc_reporting::Reporter::with_writer("mrc-tool-exec","test",std::io::sink()).context(None,None,None),
                backend: Fake {
                    events: events.clone(),
                    observe: Ok(true),
                    group: Ok(()),
                    child_fails: false,
                    wait_fails: false,
                    wait_pending: false,
                },
                ownership: Ownership::Unreaped,
            },
            events,
        )
    }
    #[tokio::test]
    async fn normal_exit_signals_before_reap_and_never_after_even_on_drop() {
        let (mut p, events) = owner();
        p.exited().await.unwrap();
        p.cleanup().unwrap();
        assert_eq!(p.reap().await.unwrap().code(), Some(7));
        p.cleanup().unwrap();
        drop(p);
        assert_eq!(
            *events.borrow(),
            ["observe_wnowait", "group_signal", "reap"]
        );
    }
    #[tokio::test]
    async fn interrupted_operation_signals_before_reap() {
        let (mut p, events) = owner();
        p.cleanup().unwrap(); // timeout/cancellation/read failure, before observed exit
        p.reap().await.unwrap();
        drop(p);
        assert_eq!(*events.borrow(), ["group_signal", "reap"]);
    }
    #[tokio::test]
    async fn signal_failure_falls_back_before_wait_and_reports_uncertainty() {
        for child_fails in [false, true] {
            let (mut p, events) = owner();
            p.backend.group = Err(Errno::EPERM);
            p.backend.child_fails = child_fails;
            assert_eq!(p.cleanup(), Err("process_cleanup_uncertain"));
            assert_eq!(p.cleanup(), Err("process_cleanup_uncertain"));
            p.reap().await.unwrap();
            drop(p);
            assert_eq!(*events.borrow(), ["group_signal", "child_signal", "reap"]);
        }
    }
    #[tokio::test]
    async fn absent_group_still_stops_owned_child() {
        let (mut p, events) = owner();
        p.backend.group = Err(Errno::ESRCH);
        p.cleanup().unwrap();
        p.reap().await.unwrap();
        drop(p);
        assert_eq!(*events.borrow(), ["group_signal", "child_signal", "reap"]);
    }
    #[tokio::test]
    async fn wait_failure_never_reenables_group_signals() {
        let (mut p, events) = owner();
        p.backend.wait_fails = true;
        p.cleanup().unwrap();
        assert_eq!(p.reap().await, Err("process_settlement_uncertain"));
        drop(p);
        assert_eq!(*events.borrow(), ["group_signal", "reap"]);
    }
    #[tokio::test]
    async fn interrupted_wait_never_reenables_group_signals() {
        let (mut p, events) = owner();
        p.backend.wait_pending = true;
        p.cleanup().unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(1), p.reap())
                .await
                .is_err()
        );
        drop(p);
        assert_eq!(*events.borrow(), ["group_signal", "reap"]);
    }
    #[tokio::test]
    async fn wait_timeout_reports_uncertainty_without_late_signals() {
        let (mut p, events) = owner();
        p.backend.wait_pending = true;
        p.cleanup().unwrap();
        assert_eq!(p.reap().await, Err("process_settlement_uncertain"));
        drop(p);
        assert_eq!(*events.borrow(), ["group_signal", "reap"]);
    }
    #[tokio::test]
    async fn lost_ownership_prohibits_all_signals() {
        let (mut p, events) = owner();
        p.backend.observe = Err(Errno::ECHILD);
        assert_eq!(p.exited().await, Err("process_ownership_uncertain"));
        assert_eq!(p.cleanup(), Err("process_ownership_uncertain"));
        assert_eq!(p.reap().await, Err("process_ownership_uncertain"));
        drop(p);
        assert_eq!(*events.borrow(), ["observe_wnowait"]);
    }
    #[test]
    fn abandoned_unreaped_owner_cleans_group_before_backend_drop() {
        let (p, events) = owner();
        drop(p);
        assert_eq!(*events.borrow(), ["group_signal"]);
    }
}
