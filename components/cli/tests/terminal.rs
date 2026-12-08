//! Exercise the real raw-mode editor under a PTY, without backend services.
#![cfg(unix)]
mod common;
use futures_util::StreamExt;
use mrc_cli::terminal::{Console, Input};
use nix::libc;
use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn terminal_child() {
    let Ok(mode) = std::env::var("MRC_PROMPT_TEST_CHILD") else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut console = Console::default();
        if mode == "component-completion" {
            console.set_component_commands(std::collections::BTreeMap::from([
                ("/fixture".into(), vec!["future_command".into()]),
            ]));
        }
        if mode.starts_with("preview") {
            let dir = std::env::var_os("MRC_TEST_PREFERENCES_DIR").unwrap();
            console.set_vocabulary(mrc_cli::config::load_vocabulary(std::path::Path::new(&dir)).unwrap());
        }
        if mode=="history" || mode.starts_with("preview"){
            let state=std::path::PathBuf::from(std::env::var_os("XDG_STATE_HOME").unwrap());
            console.set_history_path(Some(state.join("mrc/prompt-history.jsonl")));
        }
        console.start().unwrap();
        if mode == "schema-transcript" || mode == "markdown-transcript" {
            let markdown = mode == "markdown-transcript";
            let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
            let frame = |sequence, text| serde_json::json!({
                "protocol":"mrc-component", "version":1, "trace_id":trace,
                "result":{"type":"text_delta", "run_id":"11111111111111111111111111111111",
                    "turn":1, "sequence":sequence, "timestamp_ms":0,
                    "delta":{"channel":"answer","output_index":0,"part_index":0,"text":text}}
            });
            let mut text = mrc_cli::text::Text::default();
            if markdown {
                let directory = tempfile::tempdir().unwrap();
                std::fs::write(directory.path().join("formatting.yaml"), "heading_marker: '='\n").unwrap();
                std::fs::write(directory.path().join("theme.yaml"), "rules:\n  - origin: assistant\n    role: heading\n    style:\n      foreground: green\n").unwrap();
                let options = mrc_cli::config::presentation::load(directory.path()).unwrap();
                text.configure_presentation(options.clone()); console.configure_presentation(options);
            } else {
                text.set_schema(Some(serde_json::json!({"properties":{
                    "a":{"title":"First"},"b":{"title":"Second"}
                }})));
            }
            let mut events = crossterm::event::EventStream::new();
            while let Some(event) = events.next().await {
                let event = event.unwrap();
                let input = console.event(event.clone(), 1024).unwrap();
                if let crossterm::event::Event::Key(key) = event {
                    match key.code {
                        crossterm::event::KeyCode::F(1) => {
                            text.record(trace, &frame(1, if markdown { "# Title\nText **bo" } else { r#"{"b":"ready","a":"par"# })).unwrap();
                            console.print_styled(&text.flush_styled()).unwrap();
                        }
                        crossterm::event::KeyCode::F(2) => {
                            text.record(trace, &frame(2, if markdown { "ld** and `code`\n" } else { r#"t"}"# })).unwrap();
                            console.print_styled(&text.flush_styled()).unwrap();
                            console.print_styled(&text.finish_styled(trace, &[if markdown { "# Title\nText **bold** and `code`\n".into() } else { r#"{"b":"ready","a":"part"}"#.into() }], true)).unwrap();
                        }
                        _ => {}
                    }
                }
                if let Input::Line(line) = input {
                    console.print(&format!("accepted: {line}\n")).unwrap();
                    break;
                }
            }
            return;
        }
        if mode == "pipe" {
            assert!(!console.interactive());
            console.print("plain output\n").unwrap();
            return;
        }
        assert!(console.interactive());
        if mode == "size" {
            assert_eq!(console.columns(), 40);
            console.print("initial columns: 40\n").unwrap();
        }
        if mode == "error" {
            // Returning early must restore the terminal even without finish().
            console.print("failure path\n").unwrap();
            return;
        }
        if mode == "wizard-handoff" || mode == "wizard-detach-return" || mode == "env-switch" {
            use mrc_cli::foreground::{Reopen,Transfer};
            let state=std::path::PathBuf::from(std::env::var_os("XDG_STATE_HOME").unwrap());
            let counter=state.join("visits");
            let cycle=std::fs::read_to_string(&counter).ok().and_then(|s|s.parse::<usize>().ok()).unwrap_or(0);
            if cycle==0 {console.print("ordinary-ready\n").unwrap();}
            else {
                let context=std::fs::read_to_string(state.join("reference-path")).unwrap();
                assert!(!std::path::Path::new(&context).exists());
                console.print(&format!("ordinary-resumed-{}\n",cycle-1)).unwrap();
            }
            if cycle==2 {return;}
            if mode == "wizard-detach-return" && cycle == 1 {
                loop {
                    if !crossterm::event::poll(Duration::from_millis(10)).unwrap() {continue;}
                    match console.event(crossterm::event::read().unwrap(), 1024).unwrap() {
                        Input::Detach => {console.print("ordinary-detached\n").unwrap(); return;},
                        Input::Line(text) => console.print(&format!("returned-accepted: {text}\n")).unwrap(),
                        Input::Pending => {},
                        _ => panic!("unexpected returned command"),
                    }
                }
            }
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                if !crossterm::event::poll(Duration::ZERO).unwrap() {continue;}
                match console.event(crossterm::event::read().unwrap(),1024).unwrap() {
                    Input::Line(text) if text=="/wizard" && mode.starts_with("wizard-") => break,
                    Input::Command(text) if text=="/env" && mode=="env-switch" => break,
                    Input::Pending => {}, other => panic!("unexpected input: {}",matches!(other,Input::Detach)),
                }
            }
            std::fs::write(&counter,(cycle+1).to_string()).unwrap();
            console.finish().unwrap();
            let name=if mode.starts_with("wizard-"){"wizard"}else{"other"};
            let plan=Transfer{registry:state.join("environments.yaml"),name:name.into(),
                destination:mrc_entry_config::collection::Destination{entry:state.join(format!("{name}.yaml")),launcher:state.join(name)},
                reopen:Reopen{binary:state.join("source-client"),entry:state.join("ordinary.yaml"),name:Some("ordinary".into()),args:["--exact","terminal_child","--nocapture"].into_iter().map(Into::into).collect()},
                handoff:mode.starts_with("wizard-").then(||serde_json::json!({"version":1,"goal_id":"source-goal"}))};
            panic!("transfer returned: {}",plan.replace());
        }
        if mode.starts_with("picker-") {
            let goals:Vec<protocol::interfaces::goal::Goal>=serde_json::from_value(serde_json::json!([{"id":"chosen","revision":1,"name":"a goal","instructions":"","locations":[],"scope_id":"scope","runtime_ref":"test"}])).unwrap();
            let mut goals = goals;
            if mode.starts_with("picker-real") {
                let mut other = goals[0].clone(); other.id = "other".into(); other.definition.name = "beta goal".into();
                goals.push(other);
            }
            loop {
                if !crossterm::event::poll(Duration::from_millis(10)).unwrap(){continue;}
                match console.event(crossterm::event::read().unwrap(),1024).unwrap() {
                    Input::Command(command) if command=="/cli goal_choose"=>{
                        console.suspend_for_picker().unwrap();
                        console.print("deferred transcript\n").unwrap();
                        let cancel = tokio_util::sync::CancellationToken::new();
                        let operation = mrc_cli::picker::pick(&goals, &cancel); tokio::pin!(operation);
                        let picked = if mode == "picker-real-stop" {
                            tokio::select! {
                                result = &mut operation => result,
                                _ = tokio::time::sleep(Duration::from_secs(1)) => {
                                    cancel.cancel(); operation.await
                                },
                            }
                        } else { operation.await };
                        console.resume_after_picker().unwrap();
                        let result=match picked {Ok(Some(id))=>id,Ok(None)=>"cancelled".into(),Err(_)=>"error".into()};
                        console.print(&format!("picker result: {result}\n")).unwrap();
                    },
                    Input::Command(command) if command=="/cli goal_previous"=>{console.print("previous goal requested\n").unwrap();},
                    Input::Line(line)=>{console.print(&format!("accepted: {line}\n")).unwrap();break;},
                    Input::Detach=>break,
                    _=>{},
                }
            }
            return;
        }
        let mut events = crossterm::event::EventStream::new();
        let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_millis(150), Duration::from_millis(150));
        let mut half = false;
        loop {
            tokio::select! {
                _ = timer.tick() => {
                    console.print(if half {"lo\n"} else {"hel"}).unwrap();
                    half = !half;
                },
                event = events.next() => {
                    match console.event(event.unwrap().unwrap(), 1024).unwrap() {
                        Input::Pending => {},
                        Input::Detach => break,
                        Input::Command(command) if mode == "reasoning-choice" => {
                            console.print(&format!("command: {command}\n")).unwrap();
                        }
                        Input::Line(line) | Input::Command(line) => {
                            console.print_submission(&line).unwrap();
                            if mode == "size" {
                                assert_eq!(console.columns(), line.parse::<usize>().unwrap());
                                console.print(&format!("resized columns: {}\n", console.columns())).unwrap();
                            } else {
                                console.print(&format!("accepted: {line}\n")).unwrap();
                            }
                            break;
                        },
                    }
                }
            }
        }
    });
}

struct Pty {
    _state: tempfile::TempDir,
    master: File,
    slave: File,
    child: Child,
    before: libc::termios,
    real_picker: bool,
    bytes: Vec<u8>,
    screen: vt100::Parser,
}
impl Pty {
    fn start(mode: &str) -> Self {
        let mut master = -1;
        let mut slave = -1;
        let size = libc::winsize {
            ws_row: 10,
            ws_col: 40,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &size,
                )
            },
            0
        );
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        let mut before = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::tcgetattr(slave.as_raw_fd(), &mut before) },
            0
        );
        let state = tempfile::tempdir().unwrap();
        if mode == "wizard-handoff" || mode == "wizard-detach-return" || mode == "env-switch" {
            use std::os::unix::fs::{PermissionsExt,symlink};
            symlink(std::env::current_exe().unwrap(),state.path().join("source-client")).unwrap();
            symlink(env!("CARGO_BIN_EXE_mrc-switch"),state.path().join("mrc-switch")).unwrap();
            let wizard=state.path().join(if mode.starts_with("wizard-"){"wizard"}else{"other"});
            std::fs::write(&wizard, r#"#!/usr/bin/python3
import sys,termios,os,json,pathlib
flags=termios.tcgetattr(0)[3]
assert flags & termios.ICANON and flags & termios.ECHO
if os.environ['MRC_ENTRY_NAME']=='wizard':
    path=os.environ['MRC_SOURCE_HANDOFF']
    assert json.load(open(path))['goal_id']=='source-goal'
    assert os.environ['MRC_VISIT_ACTIVE']=='1'
    assert 'MRC_RETURN_INPUT_GUARD' not in os.environ
    pathlib.Path(os.environ['XDG_STATE_HOME'],'reference-path').write_text(path)
    if os.environ['MRC_PROMPT_TEST_CHILD']=='wizard-detach-return':
        os.environ['MRC_PROMPT_TEST_CHILD']='echo'
        os.execv(os.environ['MRC_TEST_CONSOLE_BINARY'],
                 [os.environ['MRC_TEST_CONSOLE_BINARY'],'--exact','terminal_child','--nocapture'])
    print('wizard-ready',flush=True)
    assert sys.stdin.readline().strip() == '/quit'
    print('wizard-exited',flush=True)
else:
    assert os.environ['MRC_ENTRY_NAME']=='other'
    assert 'MRC_SOURCE_HANDOFF' not in os.environ
    print('other-ready',flush=True)
"#).unwrap();
            std::fs::set_permissions(&wizard,std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        if mode == "history" {
            let path = state.path().join("mrc/prompt-history.jsonl");
            let mut history = mrc_cli::history::History::load(path).unwrap();
            history.record("first prompt").unwrap(); history.record("second prompt").unwrap();
        }
        if mode.starts_with("picker-") {
            use std::os::unix::fs::PermissionsExt;
            std::fs::create_dir_all(state.path().join("bin")).unwrap();
            let picker=state.path().join("bin/mrc-bubblepicker");
            if mode.starts_with("picker-real") {
                let binary = std::env::var_os("MRC_TEST_BUBBLEPICKER").expect("set MRC_TEST_BUBBLEPICKER to an absolute mrc-bubblepicker binary path");
                assert!(std::path::Path::new(&binary).is_absolute());
                std::os::unix::fs::symlink(binary, &picker).unwrap();
            } else {
                std::fs::write(&picker,common::goal_script(include_str!("fixtures/picker.py"))).unwrap();
                std::fs::set_permissions(&picker,std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        if mode.starts_with("preview") {
            let dir = state.path().join("config/mrc");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("vocabulary.json"), r#"["zzabcXa", "zzabcYb"]"#).unwrap();
        }
        if mode == "preview-ranked" {
            let mut history = mrc_cli::history::History::load(state.path().join("mrc/prompt-history.jsonl")).unwrap();
            history.record("zzabcYb zzabcYb zzabcXa").unwrap();
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "terminal_child", "--nocapture"])
            .env("MRC_PROMPT_TEST_CHILD", mode)
            .env("MRC_TEST_CONSOLE_BINARY", std::env::current_exe().unwrap())
            .env_remove("MRC_RETURN_INPUT_GUARD")
            .env("MRC_TEST_PREFERENCES_DIR", state.path().join("config/mrc"))
            .env("XDG_STATE_HOME", state.path())
            .env("XDG_CONFIG_HOME", state.path().join("config"))
            .env("TERM", "xterm-256color")
            .env_remove("NO_COLOR")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()));
        if mode.starts_with("picker-") {
            command.env_remove("MRC_COMPONENT_BIN_DIRECTORY");
            if mode == "picker-component" {
                command.env("MRC_COMPONENT_BIN_DIRECTORY", state.path().join("bin"));
                command.env("PATH", state.path().join("no-path-bin"));
            } else {
                command.env("PATH",state.path().join("bin"));
            }
        }
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        Self {
            _state: state,
            master,
            slave,
            child,
            before,
            real_picker: mode.starts_with("picker-real"),
            bytes: Vec::new(),
            screen: vt100::Parser::new(10, 40, 100),
        }
    }
    fn until(&mut self, needle: &str) {
        let start = self.bytes.len();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if self.bytes[start..]
                .windows(needle.len())
                .any(|w| w == needle.as_bytes())
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "missing {needle:?}: {:?}",
                String::from_utf8_lossy(&self.bytes)
            );
            let mut poll = libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut poll, 1, 100) } <= 0 {
                continue;
            }
            let mut buf = [0; 8192];
            let n = self.master.read(&mut buf).unwrap();
            assert!(n > 0);
            self.bytes.extend_from_slice(&buf[..n]);
            self.screen.process(&buf[..n]);
        }
    }
    // PTY reads can end in the middle of a paint. Synchronize screen assertions
    // on rendered state rather than an earlier substring in the raw byte stream.
    fn screen_until(&mut self, ready: impl Fn(&vt100::Screen) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready(self.screen.screen()) {
            assert!(Instant::now() < deadline, "screen did not settle: {}", self.screen.screen().contents());
            let mut poll = libc::pollfd { fd: self.master.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut poll, 1, 100) } <= 0 { continue; }
            let mut buf = [0; 8192];
            let n = self.master.read(&mut buf).unwrap();
            assert!(n > 0);
            self.bytes.extend_from_slice(&buf[..n]);
            self.screen.process(&buf[..n]);
        }
    }
    fn send(&mut self, text: &[u8]) {
        self.master.write_all(text).unwrap();
    }
    fn exited_and_restored(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < deadline, "child did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut after: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::tcgetattr(self.slave.as_raw_fd(), &mut after) },
            0
        );
        assert_eq!(self.before.c_lflag, after.c_lflag);
        assert_eq!(self.before.c_iflag, after.c_iflag);
        assert_eq!(self.before.c_oflag, after.c_oflag);
        assert_eq!(self.before.c_cc, after.c_cc);
        let entered = self.bytes.windows(8).filter(|b| *b == b"\x1b[?1049h").count();
        if self.real_picker {
            assert!(entered > 0);
            assert_eq!(entered, self.bytes.windows(8).filter(|b| *b == b"\x1b[?1049l").count());
        } else {
            assert_eq!(entered, 0);
        }
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn tab_completes_words_during_streaming_and_preserves_editing_cursor() {
    let mut p = Pty::start("completion");
    p.until("> ");
    p.send(b"Please imple, thanks");
    p.until("> Please imple, thanks");
    // Move before the comma; completion must preserve the following text.
    for _ in 0..8 { p.send(b"\x1b[D"); }
    p.send(b"\t");
    p.screen_until(|s|s.contents().contains("Please implement") && s.contents().contains("hello"));
    assert_eq!(p.screen.screen().cursor_position().1, 18);
    assert_eq!(p.screen.screen().contents().matches("> Please implement").count(), 1);
    p.send(b"!\r");
    p.until("accepted: Please implement!, thanks");
    p.exited_and_restored();
}

#[test]
fn tab_completes_discovered_component_operations_in_real_terminal() {
    let mut p = Pty::start("component-completion");
    p.until("> ");
    p.send(b"/fi\t fut\t");
    p.until("> /fixture future_command");
    p.send(b"\r");
    p.until("accepted: /fixture future_command");
    p.exited_and_restored();
}

#[test]
fn tab_completes_slash_names_and_arguments_in_real_terminal() {
    for (typed, expected) in [
        ("/li\t", "/live"),
        ("/bi\t", "/bin"),
        ("/hel\t", "/help"),
        ("/unknown Please imple\t", "/unknown Please imple"),
    ] {
        let mut p = Pty::start("completion");
        p.until("> ");
        p.send(typed.as_bytes());
        p.until(&format!("> {expected}"));
        p.send(b"\r");
        p.until(&format!("accepted: {expected}"));
        p.exited_and_restored();
    }
}

#[test]
fn typing_mid_stream_preserves_draft_cursor_and_accepts_the_edited_line() {
    let mut p = Pty::start("edit");
    p.until("> ");
    p.send(b"draft");
    p.until("hello\r\n> draft");
    p.send(b"\x1b[D\x1b[DX");
    p.until("> draXft");
    assert_eq!(p.screen.screen().contents().matches("> draXft").count(), 1);
    assert_eq!(p.screen.screen().cursor_position().1, 6);
    p.send(b"\r");
    p.until("accepted: draXft");
    p.exited_and_restored();
}

#[test]
fn bracketed_multiline_paste_waits_for_enter() {
    let mut p = Pty::start("paste");
    p.until("> ");
    p.send(b"\x1b[200~line1\nline2\x1b[201~");
    p.until("> [+2 lines]");
    assert!(!String::from_utf8_lossy(&p.bytes).contains("accepted:"));
    p.send(b"\r");
    p.until("accepted: line1\r\nline2");
    p.exited_and_restored();
}

#[test]
fn ctrl_c_clears_draft_without_closing_client() {
    let mut p = Pty::start("clear-prompt");
    p.until("> ");
    p.send(b"discard-this");
    p.until("discard-this");
    p.send(b"\x03kept\r");
    p.until("accepted: kept");
    p.exited_and_restored();
}

#[test]
fn detach_and_early_error_restore_terminal_settings() {
    for mode in ["ctrl-d", "error"] {
        let mut p = Pty::start(mode);
        if mode != "error" {
            p.until("> ");
            p.send(b"draft\x04");
        }
        p.exited_and_restored();
    }
}

#[test]
fn output_width_follows_native_terminal_resize() {
    let mut p = Pty::start("size");
    p.until("initial columns: 40");
    let size = libc::winsize {
        ws_row: 10,
        ws_col: 47,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe { libc::ioctl(p.slave.as_raw_fd(), libc::TIOCSWINSZ, &size) },
        0
    );
    p.send(b"47\r");
    p.until("resized columns: 47");
    p.exited_and_restored();
}

#[test]
fn redirected_output_stays_plain() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "terminal_child", "--nocapture"])
        .env("MRC_PROMPT_TEST_CHILD", "pipe")
        .env("TERM", "xterm-256color")
            .env_remove("NO_COLOR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("plain output\n"));
    assert!(!output.stdout.contains(&0x1b));
}

#[test]
fn schema_transcript_streams_in_order_and_preserves_the_native_prompt() {
    let mut p = Pty::start("schema-transcript");
    p.until("> ");
    p.send(b"draft");
    p.until("> draft");
    p.send(b"\x1bOP"); // F1: B is complete, A has only a partial string.
    p.until("par");
    assert!(!String::from_utf8_lossy(&p.bytes).contains("# Second"));
    p.send(b"\x1bOQ"); // F2: finish A, immediately release B.
    p.until("ready");
    p.screen_until(|s| s.contents().contains("> draft") && s.cursor_position().1 == 7);
    let output = String::from_utf8_lossy(&p.bytes);
    assert!(output.find("# First").unwrap() < output.find("# Second").unwrap());
    assert!(!output.contains(r#"{"b":"#));
    assert_eq!(p.screen.screen().cursor_position().1, 7);
    p.send(b"\r");
    p.until("accepted: draft");
    p.exited_and_restored();
}

#[test]
fn markdown_transcript_applies_personal_theme_and_preserves_the_draft() {
    let mut p = Pty::start("markdown-transcript");
    p.until("> "); p.send(b"draft"); p.until("> draft");
    p.send(b"\x1bOP"); p.screen_until(|s|s.contents().contains("= Title") && s.contents().contains("Text"));
    assert!(!p.screen.screen().contents().contains("**bo"));
    p.send(b"\x1bOQ");
    p.screen_until(|s|s.contents().contains("Text bold and code") && s.contents().contains("> draft") && s.cursor_position().1==7);
    let bytes = String::from_utf8_lossy(&p.bytes);
    assert!(bytes.contains("\x1b[38;5;2m"));
    assert!(!p.screen.screen().contents().contains("**"));
    assert!(!bytes.contains("\x1b[?1049h"));
    p.send(b"\r"); p.until("accepted: draft"); p.exited_and_restored();
}

#[test]
fn command_mode_browses_persisted_history_during_output() {
    let mut p = Pty::start("history"); p.until("> ");
    p.send(b"draft"); p.until("> draft");
    p.send(b"\x1b"); p.until(": draft");
    p.send(b"k"); p.until(": second prompt");
    p.send(b"k"); p.until(": first prompt");
    p.until("hello\r\n: first prompt");
    p.send(b"jj"); p.until(": draft");
    p.send(b"i!\r"); p.until("accepted: draft!");
    p.exited_and_restored();
}

#[test]
fn insert_mode_ctrl_g_opens_picker_and_restores_draft_and_cursor() {
    let mut p = Pty::start("picker-cancel");
    p.until("> ");
    p.send(b"draft");
    p.until("> draft");
    p.send(b"\x1b[D");
    p.send(b"\x07");
    p.until("picker-ready");
    p.send(b"choose\n");
    p.until("picker result: cancelled");
    p.screen_until(|screen| screen.contents().contains("> draft"));
    assert_eq!(p.screen.screen().cursor_position().1, 6);
    p.send(b"X\r");
    p.until("accepted: drafXt");
    p.exited_and_restored();
}

#[test]
fn picker_handoff_restores_draft_cursor_mode_and_termios_on_select_cancel_and_error() {
    for (mode,result) in [("picker-select","chosen"),("picker-cancel","cancelled"),("picker-error","error"),("picker-component","chosen")] {
        let mut p=Pty::start(mode);p.until("> ");
        p.send(b"draft");p.until("> draft");p.send(b"\x1b[D");
        p.send(b"\x1b");p.until(": draft");p.send(b"\x07");
        p.until("picker-ready");
        assert!(!String::from_utf8_lossy(&p.bytes).contains("deferred transcript"));
        p.send(b"choose\n");p.until(&format!("picker result: {result}"));
        p.send(b"\x00");p.until("previous goal requested");
        p.screen_until(|screen|screen.contents().contains(": draft"));
        assert_eq!(p.screen.screen().cursor_position().1,6);
        assert_eq!(String::from_utf8_lossy(&p.bytes).matches("deferred transcript").count(),1);
        p.send(b"iX\r");p.until("accepted: drafXt");p.exited_and_restored();
    }
}


#[test]
fn live_preview_refines_at_fork_keeps_cursor_and_tab_accepts_under_streaming() {
    let mut p = Pty::start("preview");
    p.until("> ");
    p.send(b"zzab");
    p.screen_until(|s| s.contents().contains("> zzabc") && s.cursor_position().1 == 6);
    let row = p.screen.screen().cursor_position().0;
    assert_eq!(p.screen.screen().cell(row, 6).unwrap().bgcolor(), vt100::Color::Idx(6));
    assert!(!p.screen.screen().cell(row, 6).unwrap().underline());
    assert!(!p.screen.screen().cell(row, 5).unwrap().underline());
    assert_eq!(p.screen.screen().cell(row, 5).unwrap().bgcolor(), vt100::Color::Default);
    assert!(!p.screen.screen().hide_cursor());
    // The same preview and cursor survive asynchronous unfinished-line output.
    p.until("hello\r\n");
    p.screen_until(|s| s.contents().contains("> zzabc") && s.cursor_position().1 == 6);
    p.send(b"c");
    p.screen_until(|s| s.contents().contains("> zzabc") && s.cursor_position().1 == 7);
    let row = p.screen.screen().cursor_position().0;
    assert!(!p.screen.screen().cell(row, 6).unwrap().underline());
    assert_eq!(p.screen.screen().cell(row, 6).unwrap().bgcolor(), vt100::Color::Default);
    p.send(b"X");
    p.screen_until(|s| s.contents().contains("> zzabcXa") && s.cursor_position().1 == 8);
    p.send(b"\t");
    p.screen_until(|s| s.contents().contains("> zzabcXa") && s.cursor_position().1 == 9);
    let row = p.screen.screen().cursor_position().0;
    assert!(!p.screen.screen().cell(row, 8).unwrap().underline());
    assert_eq!(p.screen.screen().cell(row, 8).unwrap().bgcolor(), vt100::Color::Default);
    p.send(b"!\r");
    p.until("accepted: zzabcXa!");
    p.exited_and_restored();
}

#[test]
fn preview_is_not_accepted_by_enter_or_space() {
    for (keys, expected) in [
        (b"\r".as_slice(), "accepted: zzab\r\n"),
        (b" \r".as_slice(), "accepted: zzab \r\n"),
    ] {
        let mut p = Pty::start("preview");
        p.until("> ");
        p.send(b"zzab");
        p.screen_until(|s| s.contents().contains("> zzabc") && s.cursor_position().1 == 6);
        p.send(keys);
        p.until(expected);
        p.exited_and_restored();
    }
}

#[test]
fn preview_is_hidden_in_command_mode_and_atomic_paste() {
    let mut p = Pty::start("preview");
    p.until("> ");
    p.send(b"zzab");
    p.screen_until(|s| s.contents().contains("> zzabc") && s.cursor_position().1 == 6);
    p.send(b"\x1b");
    p.screen_until(|s| s.contents().contains(": zzab") && !s.contents().contains(": zzabc"));
    p.send(b"i");
    p.screen_until(|s| s.contents().contains("> zzabc") && s.cursor_position().1 == 6);
    p.send(b"\x15\x1b[200~zzab\x1b[201~");
    p.screen_until(|s| s.contents().contains("> [+1 lines]") && !s.contents().contains("> zzabc"));
    p.send(b"\t\r");
    p.until("accepted: zzab\r\n");
    p.exited_and_restored();
}

#[test]
fn fork_preview_uses_persisted_usage_and_tab_accepts_the_whole_word() {
    let mut p = Pty::start("preview-ranked");
    p.until("> ");
    p.send(b"zzab");
    p.screen_until(|s| s.contents().contains("> zzabcyb") && s.cursor_position().1 == 6);
    let row = p.screen.screen().cursor_position().0;
    assert_eq!(p.screen.screen().cell(row, 6).unwrap().bgcolor(), vt100::Color::Idx(6));
    p.send(b"\t");
    p.screen_until(|s| s.contents().contains("> zzabcyb") && s.cursor_position().1 == 9);
    p.send(b"\r");
    p.until("accepted: zzabcyb");
    p.exited_and_restored();
}

#[test]
fn reasoning_choice_survives_output_and_dispatches_without_enter() {
    let mut p = Pty::start("reasoning-choice"); p.until("> ");
    p.send(b"draft"); p.until("> draft");
    p.send(b"\x1b[D\x1b"); p.until(": draft");
    p.send(b"r"); p.until("Enter reasoning level");
    p.until("hello\r\n: Enter reasoning level");
    assert!(!p.screen.screen().contents().contains("draft"));
    p.send(b"4"); p.until("command: /cli future_reasoning_set high");
    p.until("> draft");
    p.send(b"!\r"); p.until("accepted: draf!t");
    p.exited_and_restored();
}

#[test]
fn reasoning_choice_escape_restores_draft_without_dispatch() {
    let mut p = Pty::start("reasoning-choice"); p.until("> ");
    p.send(b"draft"); p.until("> draft");
    p.send(b"\x1b"); p.until(": draft");
    p.send(b"r"); p.until("Enter reasoning level");
    p.send(b"\x1b"); p.until(": draft");
    p.send(b"i!\r"); p.until("accepted: draft!");
    p.exited_and_restored();
    assert!(!String::from_utf8_lossy(&p.bytes).contains("command: /cli future_reasoning_set"));
}

#[test]
fn submission_echo_precedes_command_result() {
    let mut p = Pty::start("echo");
    p.until("> ");
    p.send(b"/last exec\r");
    p.until("accepted: /last exec");
    p.exited_and_restored();
    let output = String::from_utf8_lossy(&p.bytes);
    let echo = output.find("> /last exec\r\n").expect("literal submission echo");
    assert!(echo < output.find("accepted: /last exec").unwrap());
}

// Explicit opt-in: mrc-bubblepicker is a suite-built executable, not a CLI Cargo dependency.
#[test]
#[ignore = "requires MRC_TEST_BUBBLEPICKER pointing to the real mrc-bubblepicker binary"]
fn bubblepicker_real_selection_history_space_and_cancel_restore_editor() {
    let mut p = Pty::start("picker-real"); p.until("> ");
    p.send(b"draft"); p.until("> draft"); p.send(b"\x1b[D\x1b"); p.until(": draft");
    for (key, result) in [(b'b', "other"), (b' ', "chosen"), (0x1b, "cancelled"), (b' ', "other")] {
        p.send(b"\x07");
        p.screen_until(|s| s.contents().contains("bubblepicker") && s.contents().contains("beta goal"));
        p.send(&[key]); p.until(&format!("picker result: {result}"));
        p.screen_until(|s| s.contents().contains(": draft") && s.cursor_position().1 == 6);
    }
    let history: serde_json::Value = serde_json::from_slice(&std::fs::read(p._state.path().join("bubblepicker/history.json")).unwrap()).unwrap();
    assert!(history["groups"]["mrc-goals"].is_object());
    assert_eq!(String::from_utf8_lossy(&p.bytes).matches("deferred transcript").count(), 4);
    p.send(b"iX\r"); p.until("accepted: drafXt"); p.exited_and_restored();
}

#[test]
#[ignore = "requires MRC_TEST_BUBBLEPICKER pointing to the real mrc-bubblepicker binary"]
fn bubblepicker_real_external_cancellation_restores_terminal() {
    let mut p = Pty::start("picker-real-stop"); p.until("> ");
    p.send(b"draft"); p.until("> draft"); p.send(b"\x07");
    p.screen_until(|s| s.contents().contains("bubblepicker"));
    p.until("picker result: cancelled");
    p.screen_until(|s| s.contents().contains("> draft"));
    assert!(!p._state.path().join("bubblepicker/history.json").exists());
    p.send(b"!\r"); p.until("accepted: draft!"); p.exited_and_restored();
}

#[test]
fn wizard_foreground_handoff_returns_twice_and_restores_terminal() {
    let mut pty=Pty::start("wizard-handoff");
    pty.until("ordinary-ready");
    for cycle in 0..2 {
        pty.send(b"/wizard\r");
        pty.until("wizard-ready");
        #[cfg(target_os="linux")]
        assert_eq!(std::fs::read_link(format!("/proc/{}/exe",pty.child.id())).unwrap(),
            std::fs::canonicalize(env!("CARGO_BIN_EXE_mrc-switch")).unwrap());
        pty.send(b"/quit\r");
        pty.until(&format!("ordinary-resumed-{cycle}"));
    }
    pty.exited_and_restored();
}
#[test]
fn wizard_ctrl_d_burst_does_not_detach_returned_source_and_fresh_press_does() {
    let mut pty = Pty::start("wizard-detach-return");
    pty.until("ordinary-ready");
    pty.send(b"/wizard\r");
    // The destination execs this same production Console fixture in echo mode.
    pty.until("\x1b[?2004h");
    for _ in 0..40 {
        pty.send(b"\x04");
        std::thread::sleep(Duration::from_millis(30));
    }
    pty.screen_until(|screen| screen.contents().contains("ordinary-resumed-0"));
    assert!(pty.child.try_wait().unwrap().is_none());
    // Output and elapsed time since return do not release an ongoing burst.
    std::thread::sleep(Duration::from_millis(600));
    assert!(pty.child.try_wait().unwrap().is_none());
    pty.send(b"\x04");
    pty.until("ordinary-detached");
    pty.exited_and_restored();
}

#[test]
fn wizard_ctrl_d_single_returns_and_unrelated_input_is_preserved() {
    let mut pty = Pty::start("wizard-detach-return");
    pty.until("ordinary-ready");
    pty.send(b"/wizard\r");
    pty.until("\x1b[?2004h");
    pty.send(b"\x04");
    pty.until("ordinary-resumed-0");
    pty.send(b"kept input\r");
    pty.until("returned-accepted: kept input");
    pty.send(b"\x04");
    pty.until("ordinary-detached");
    pty.exited_and_restored();
}

#[test]
fn f6_plain_switch_replaces_source_without_return() {
    let mut pty=Pty::start("env-switch");
    pty.until("ordinary-ready");
    pty.send(b"\x1b[17~");
    pty.until("other-ready");
    pty.exited_and_restored();
    assert!(!String::from_utf8_lossy(&pty.bytes).contains("ordinary-resumed"));
}
