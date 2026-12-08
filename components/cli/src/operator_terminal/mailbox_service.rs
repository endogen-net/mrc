//! The CLI owns its Mailbox lease and observes the service from spawn through exit.
use crate::failure::Failure;
use mrc_invocation::observation::RetentionSelection;
use std::{io::{self, IsTerminal, Write}, path::{Path, PathBuf}, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::{ChildStdout, Command}, task::JoinHandle, time::timeout};
use tokio::sync::oneshot;

pub(super) struct MailboxService {
    stdout: Option<ChildStdout>,
    shutdown: Option<oneshot::Sender<()>>,
    supervisor: Option<JoinHandle<()>>,
}

impl MailboxService {
    pub(super) async fn start(bin: PathBuf, owner: &Path, consumer: &Path, archive: Option<PathBuf>) -> io::Result<Self> {
        let inherited = RetentionSelection::from_env()?;
        let selection = match archive {
            Some(path) if !inherited.enabled() => RetentionSelection::socket(path)?,
            _ => inherited,
        };
        let expected = protocol::error_store::Expected {
            component: Some("mrc-mailbox".into()), executable: Some(bin.display().to_string()),
            trace_id: None, request_id: None, operation: None,
        };
        let mut observer = mrc_invocation::observation::for_request_selected(
            "mrc-cli", env!("CARGO_PKG_VERSION"), expected, false, selection.clone());
        observer.on_retention_failure(|facts, reader| {
            let mut journal = mrc_emergency::Journal::from_environment(
                mrc_emergency::Entry::MrcCli, env!("CARGO_PKG_VERSION"));
            journal.retention_failure(None, facts, reader)
        });
        let mut command = std::process::Command::new(bin);
        selection.configure_local(&mut command);
        let mut child = match Command::from(command).arg("--socket").arg(owner)
            .arg("--consumer-socket").arg(consumer).arg("--lease-stdin")
            .process_group(0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .kill_on_drop(true).spawn() {
            Ok(child) => child,
            Err(error) => {
                observer.mark_abnormal();
                observer.native_failure("subprocess_spawn_failed", "Mailbox could not start", &error, Default::default())?;
                observer.finish_async(false, serde_json::json!({"started":false})).await?;
                return Err(error);
            }
        };
        let mut stderr = child.stderr.take().expect("piped Mailbox diagnostics");
        // Child::wait closes stdin unless the lease has a separate owner.
        let lease = child.stdin.take();
        let stdout = child.stdout.take();
        // Dropping the sender also requests shutdown if attachment setup or the
        // foreground session is interrupted. The same task owns reaping and EOF.
        let (shutdown, stopped) = oneshot::channel::<()>();
        // Keep the foreground terminal display. A supervising observer receives
        // selected upstream evidence through the shared observation protocol.
        let display = !selection.enabled() || io::stderr().is_terminal();
        let supervisor = tokio::spawn(async move {
            let (status, eof) = {
                let drain = async {
                    let mut buffer = [0; 8192];
                    loop {
                        match stderr.read(&mut buffer).await {
                            Ok(0) => break true,
                            Ok(n) => {
                                observer.stderr_bytes(&buffer[..n]);
                                if display && let Err(e) = io::stderr().write_all(&buffer[..n]) {
                                    let _ = observer.native_failure("output_delivery_failed", "Mailbox diagnostic display failed", &e, Default::default());
                                }
                            }
                            Err(e) => {
                                let _ = observer.native_failure("endpoint_read_failed", "Mailbox stderr read failed", &e, Default::default());
                                break false;
                            }
                        }
                    }
                };
                let wait = async {
                    tokio::select! {
                        status = child.wait() => return status,
                        _ = stopped => {},
                    }
                    drop(lease);
                    match timeout(Duration::from_secs(5), child.wait()).await {
                        Ok(status) => status,
                        Err(_) => {
                            child.start_kill()?;
                            timeout(Duration::from_secs(2), child.wait()).await.map_err(io::Error::other)?
                        }
                    }
                };
                tokio::pin!(drain, wait);
                tokio::select! {
                    eof = &mut drain => (wait.await, eof),
                    status = &mut wait => (status, timeout(Duration::from_secs(2), drain).await.unwrap_or(false)),
                }
            };
            if let Err(e) = &status {
                let _ = observer.native_failure("endpoint_wait_failed", "Mailbox wait failed", e, Default::default());
            }
            if !eof || !status.as_ref().is_ok_and(|s| s.success()) { observer.mark_abnormal(); }
            let facts = serde_json::json!({"started":true,"exit_code":status.ok().and_then(|s| s.code()),"stderr_eof":eof});
            if let Err(e) = observer.finish_async(eof, facts).await {
                Failure::new("observer_failed", true).native(e).observation();
            }
        });
        Ok(Self { stdout, shutdown: Some(shutdown), supervisor: Some(supervisor) })
    }

    pub(super) fn stdout(&mut self) -> Option<ChildStdout> { self.stdout.take() }

    pub(super) async fn close(&mut self) {
        drop(self.shutdown.take());
        if let Some(task) = self.supervisor.take() && let Err(e) = task.await {
            Failure::new("observer_failed", true).native_error(&e).observation();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn lease_stays_open_until_shutdown_and_exit_is_awaited() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("fixture");
        fs::write(&executable, "#!/bin/sh\necho ready\ncat >/dev/null\nprintf exited > \"$2\"\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let marker = dir.path().join("exit");
        let mut service = MailboxService::start(executable, &marker, &dir.path().join("unused"), None).await.unwrap();
        let mut ready = String::new();
        BufReader::new(service.stdout().unwrap()).read_line(&mut ready).await.unwrap();
        assert_eq!(ready, "ready\n");
        assert!(!marker.exists());
        service.close().await;
        assert_eq!(fs::read(marker).unwrap(), b"exited");
    }

    #[tokio::test]
    #[ignore = "run after the suite build with MRC_TEST_BIN_DIR and filesystem Unix sockets"]
    async fn private_mailbox_report_is_retrievable_by_its_original_id() {
        use protocol::interfaces::mailbox as m;
        let bins = PathBuf::from(std::env::var_os("MRC_TEST_BIN_DIR").expect("suite binary directory"));
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("error.sock");
        let mut error = Command::new(bins.join("mrc-error")).arg("serve").arg("--socket").arg(&archive)
            .arg("--directory").arg(dir.path().join("store")).env_remove("MRC_ERROR_SOCKET")
            .env_remove("MRC_ERROR_UPSTREAM").kill_on_drop(true).spawn().unwrap();
        timeout(Duration::from_secs(5), async {
            while !archive.exists() {
                assert!(error.try_wait().unwrap().is_none(), "Error exited before binding");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let consumer = dir.path().join("consumer.sock");
        let mut mailbox = MailboxService::start(bins.join("mrc-mailbox"), &dir.path().join("owner.sock"),
            &consumer, Some(archive.clone())).await.unwrap();
        let mut ready = String::new();
        BufReader::new(mailbox.stdout().unwrap()).read_line(&mut ready).await.unwrap();
        assert!(matches!(serde_json::from_str::<m::Reply>(&ready).unwrap(), m::Reply::Ready{..}));
        // Owner-only command on the consumer socket gives a real Mailbox report ID.
        let request = m::Request { protocol: m::Protocol::MrcMailbox, version: m::VERSION,
            request_id: super::super::trace(), trace_id: super::super::trace(), command: m::Command::CreateSet{} };
        let mut stream = tokio::net::UnixStream::connect(&consumer).await.unwrap();
        let mut bytes = serde_json::to_vec(&request).unwrap();
        bytes.push(b'\n');
        stream.write_all(&bytes).await.unwrap();
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).await.unwrap();
        let response: m::Response = serde_json::from_str(&reply).unwrap();
        let id = response.report_id.unwrap();
        assert!(matches!(response.reply, m::Reply::Error{uncertain:false,..}));
        mailbox.close().await;
        let query = Command::new(bins.join("mrc-error")).arg("get").arg("--socket").arg(&archive)
            .arg("--report").arg(&id).output().await.unwrap();
        assert!(query.status.success(), "{}", String::from_utf8_lossy(&query.stderr));
        let result: serde_json::Value = serde_json::from_slice(&query.stdout).unwrap();
        assert_eq!(result["header"]["report_id"], id);
        assert_eq!(result["header"]["component"], "mrc-mailbox");
        assert_eq!(result["header"]["trace_id"], request.trace_id.to_string());
        assert_eq!(result["header"]["request_id"], request.request_id.to_string());
        assert_eq!(result["header"]["operation"], "create_set");
        assert!(result["storage"]["settlement"].is_object());
        error.kill().await.unwrap();
    }
}
