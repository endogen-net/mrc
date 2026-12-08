#![cfg(target_os = "linux")]
use mrc_cli::process::{Launch, invoke};
use std::{fs, os::unix::fs::PermissionsExt};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
// Serialize executable-fixture creation/launch to avoid cross-test fork races.
// A transient fixture launch failure was observed with concurrent tests.
static FIXTURES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn script(dir: &TempDir, body: &str) -> std::path::PathBuf {
    let path = dir.path().join("child");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}
#[tokio::test]
async fn incremental_output_and_stderr_are_drained() {
    let _fixture_guard = FIXTURES.lock().await;
    let dir = TempDir::new().unwrap();
    let path = script(
        &dir,
        "cat >/dev/null\nprintf '{'\nprintf 'a}\\n'\nhead -c 60000 /dev/zero >&2\nprintf '{}\\n'",
    );
    let mut frames = vec![];
    let out = invoke(
        Launch {ssh:None,
            command: &path,
            args: &[],
            cwd: None,
            input: b"{}",
            frame_limit: 100,
            output_limit: 1000,
        },
        &CancellationToken::new(),
        |f,_reference| {
            frames.push(f.to_vec());
            Ok(())
        },
    )
    .await
    .unwrap_or_else(|f| panic!("{}", f.message));
    assert_eq!(out.exit.code(), Some(0));
    assert_eq!(frames, vec![b"{a}".to_vec(), b"{}".to_vec()]);
    assert!(out.error.is_none());
    assert_eq!(out.observed_reports.observed_bytes,60000);
}
#[tokio::test]
async fn truncated_then_another_process() {
    let _fixture_guard = FIXTURES.lock().await;
    let dir = TempDir::new().unwrap();
    let path = script(&dir, "cat >/dev/null\nprintf '{'");
    let out = invoke(
        Launch {ssh:None,
            command: &path,
            args: &[],
            cwd: None,
            input: b"{}",
            frame_limit: 100,
            output_limit: 1000,
        },
        &CancellationToken::new(),
        |_,_| Ok(()),
    )
    .await
    .unwrap_or_else(|f| panic!("{}", f.message));
    assert_eq!(out.error, Some("truncated subprocess frame"));
    let path = script(&dir, "cat >/dev/null\nprintf '{}\\n'");
    let out = invoke(
        Launch {ssh:None,
            command: &path,
            args: &[],
            cwd: None,
            input: b"{}",
            frame_limit: 100,
            output_limit: 1000,
        },
        &CancellationToken::new(),
        |_,_| Ok(()),
    )
    .await
    .unwrap_or_else(|f| panic!("{}", f.message));
    assert!(out.error.is_none());
}
#[tokio::test]
async fn request_cancellation_awaits_child_cleanup_not_a_success_claim() {
    let _fixture_guard = FIXTURES.lock().await;
    let dir = TempDir::new().unwrap();
    let path = script(
        &dir,
        "trap 'printf \"cancelled\\n\"; printf cleaned > cleaned; exit 130' TERM\ncat >/dev/null\nprintf 'ready\\n'\nwhile :; do sleep 0.02; done",
    );
    let token = CancellationToken::new();
    let signal = token.clone();
    let mut got = vec![];
    let out = invoke(
        Launch {ssh:None,
            command: &path,
            args: &[],
            cwd: Some(dir.path()),
            input: b"{}",
            frame_limit: 100,
            output_limit: 1000,
        },
        &token,
        |f,_reference| {
            got.push(f.to_vec());
            if f == b"ready" {
                signal.cancel();
            }
            Ok(())
        },
    )
    .await
    .unwrap_or_else(|f| panic!("{}", f.message));
    assert!(out.cancellation_requested);
    assert_eq!(out.exit.code(), Some(130));
    assert_eq!(fs::read(dir.path().join("cleaned")).unwrap(), b"cleaned");
    assert_eq!(got, vec![b"ready".to_vec(), b"cancelled".to_vec()]);
    assert!(out.error.is_none());
    let path = script(&dir, "cat >/dev/null\nprintf '{}\\n'");
    let next = invoke(
        Launch {ssh:None,
            command: &path,
            args: &[],
            cwd: None,
            input: b"{}",
            frame_limit: 100,
            output_limit: 1000,
        },
        &CancellationToken::new(),
        |_,_| Ok(()),
    )
    .await
    .unwrap_or_else(|f| panic!("{}", f.message));
    assert_eq!(next.exit.code(), Some(0));
    assert!(next.error.is_none());
}
#[tokio::test]
async fn rejection_requests_cleanup_and_never_forwards_diagnostics() {
    let _fixture_guard = FIXTURES.lock().await;
    let dir = TempDir::new().unwrap();
    let path = script(
        &dir,
        "trap 'printf cleaned > cleaned; exit 1' TERM\ncat >/dev/null\nprintf 'invalid\\n'\nprintf 'PRIVATE diagnostic' >&2\nwhile :; do sleep 0.02; done",
    );
    let out = invoke(
        Launch {ssh:None,
            command: &path,
            args: &[],
            cwd: Some(dir.path()),
            input: b"{}",
            frame_limit: 100,
            output_limit: 1000,
        },
        &CancellationToken::new(),
        |_,_| Err("invalid event"),
    )
    .await
    .unwrap_or_else(|f| panic!("{}", f.message));
    assert_eq!(out.error, Some("invalid event"));
    assert_eq!(out.exit.code(), Some(1));
    assert!(dir.path().join("cleaned").exists());
}
#[tokio::test]
async fn signal_request_does_not_override_actual_exit() {
    let _fixture_guard = FIXTURES.lock().await;
    let dir = TempDir::new().unwrap();
    let path = script(
        &dir,
        "trap 'printf final\\\\n; exit 0' TERM\ncat >/dev/null\nprintf 'ready\\n'\nwhile :; do sleep 0.02; done",
    );
    let token = CancellationToken::new();
    let signal = token.clone();
    let out = invoke(
        Launch {ssh:None,
            command: &path,
            args: &[],
            cwd: None,
            input: b"{}",
            frame_limit: 100,
            output_limit: 1000,
        },
        &token,
        |f,_reference| {
            if f == b"ready" {
                signal.cancel();
            }
            Ok(())
        },
    )
    .await
    .unwrap_or_else(|f| panic!("{}", f.message));
    assert!(out.cancellation_requested);
    assert_eq!(out.exit.code(), Some(0));
}

#[tokio::test]
async fn noncooperative_cancellation_and_rejection_are_bounded() {
    let _fixture_guard = FIXTURES.lock().await;
    for reject in [false, true] {
        let dir = TempDir::new().unwrap();
        let path = script(
            &dir,
            "trap '' TERM\ncat >/dev/null\nprintf 'ready\\n'\nexec sleep 60",
        );
        let token = CancellationToken::new();
        let signal = token.clone();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            invoke(
                Launch {ssh:None,
                    command: &path,
                    args: &[],
                    cwd: None,
                    input: b"{}",
                    frame_limit: 100,
                    output_limit: 1000,
                },
                &token,
                |_,_| {
                    if reject {
                        Err("invalid event")
                    } else {
                        signal.cancel();
                        Ok(())
                    }
                },
            ),
        )
        .await
        .expect("cleanup hung");
        let failure = result
            .err()
            .expect("forced termination must not claim cleanup");
        assert!(failure.uncertain);

        assert!(failure.message.contains("settlement unconfirmed"));
    }
}

#[tokio::test]
async fn cancellation_is_bounded_after_pipes_close_and_while_input_blocks() {
    let _fixture_guard = FIXTURES.lock().await;
    for closed in [false, true] {
        let dir = TempDir::new().unwrap();
        let body = if closed {
            "trap '' TERM\ncat >/dev/null\nexec 1>&- 2>&-\nexec sleep 60"
        } else {
            "trap '' TERM\nexec sleep 60"
        };
        let path = script(&dir, body);
        let token = CancellationToken::new();
        let signal = token.clone();
        let input = vec![0; if closed { 2 } else { 1024 * 1024 }];
        let result = tokio::time::timeout(std::time::Duration::from_secs(8), async {
            let (result, ()) = tokio::join!(
                invoke(
                    Launch {ssh:None,
                        command: &path,
                        args: &[],
                        cwd: None,
                        input: &input,
                        frame_limit: 100,
                        output_limit: 1000
                    },
                    &token,
                    |_,_| Ok(())
                ),
                async {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    signal.cancel();
                },
            );
            result
        })
        .await
        .expect("cleanup hung");
        let failure = result.err().expect("forced termination must stop session");
        assert!(failure.uncertain);

    }
}

#[tokio::test]
async fn child_exit_with_descendant_pipes_is_bounded_without_claiming_cleanup() {
    let _fixture_guard = FIXTURES.lock().await;
    let dir = TempDir::new().unwrap();
    let path = script(
        &dir,
        "sleep 60 &\nprintf '%s' $! > descendant\nprintf 'ready\\n'\nexit 0",
    );
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        invoke(
            Launch {ssh:None,
                command: &path,
                args: &[],
                cwd: Some(dir.path()),
                input: b"",
                frame_limit: 100,
                output_limit: 1000,
            },
            &CancellationToken::new(),
            |_,_| Ok(()),
        ),
    )
    .await;
    // UI does not own this descendant. The fixture owner cleans it up even if
    // the bounded-cleanup assertion fails.
    let pid: i32 = fs::read_to_string(dir.path().join("descendant"))
        .unwrap()
        .parse()
        .unwrap();
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    );
    let failure = result
        .expect("inherited pipes hung")
        .err()
        .expect("must report uncertainty");
    assert!(failure.uncertain);
    assert!(failure.uncertain);
    assert!(failure.message.contains("settlement unconfirmed"));
}
