//! Focused real-executable discovery checks; no credentials or provider fixtures.
use protocol::Discovery;
use serde_json::Value;
use std::{
    io::Read,
    os::unix::{net::UnixListener, process::CommandExt},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

// A discovery process is killed if it tries provider/observer networking,
// runtime threads/subprocesses, stdin reads or SIGINT/SIGTERM handler setup.
// Loader file reads and Rust's baseline SIGPIPE/stack handlers remain permitted.
unsafe fn deny_operation_effects() -> std::io::Result<()> {
    fn load(offset: u32) -> libc::sock_filter {
        libc::sock_filter {
            code: (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
            jt: 0,
            jf: 0,
            k: offset,
        }
    }
    fn equal(value: u32, skip: u8) -> libc::sock_filter {
        libc::sock_filter {
            code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
            jt: 0,
            jf: skip,
            k: value,
        }
    }
    fn ret(value: u32) -> libc::sock_filter {
        libc::sock_filter {
            code: (libc::BPF_RET | libc::BPF_K) as u16,
            jt: 0,
            jf: 0,
            k: value,
        }
    }
    let mut filter = vec![load(0)]; // seccomp_data.nr
    for syscall in [
        libc::SYS_socket,
        libc::SYS_connect,
        libc::SYS_clone,
        libc::SYS_clone3,
        libc::SYS_fork,
        libc::SYS_vfork,
        libc::SYS_mkdir,
        libc::SYS_mkdirat,
    ] {
        filter.extend([
            equal(syscall as u32, 1),
            ret(libc::SECCOMP_RET_KILL_PROCESS),
        ]);
    }
    for (syscall, argument) in [
        (libc::SYS_read, 0),
        (libc::SYS_readv, 0),
        (libc::SYS_rt_sigaction, libc::SIGINT),
        (libc::SYS_rt_sigaction, libc::SIGTERM),
    ] {
        filter.extend([
            equal(syscall as u32, 3),
            load(16),
            equal(argument as u32, 1),
            ret(libc::SECCOMP_RET_KILL_PROCESS),
            load(0),
        ]);
    }
    filter.push(ret(libc::SECCOMP_RET_ALLOW));
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: valid filter buffer retained through the synchronous prctl calls.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0
        || unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
fn assert_owned_property_metadata(schema: &Value) {
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            if let Some(flag) = property.get("x-mrc-sensitive") { assert!(flag.is_boolean(), "{name}"); }
            if property["x-mrc-sensitive"] == true {
                assert!(property.get("default").is_none_or(Value::is_null), "{name}");
            }
        }
    }
    match schema {
        Value::Object(values) => values.values().for_each(assert_owned_property_metadata),
        Value::Array(values) => values.iter().for_each(assert_owned_property_metadata),
        _ => {}
    }
}
#[test]
fn discovery_is_one_complete_wire_advertisement_without_operation_effects() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("observer.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mrc-turn"));
    command
        .args(["describe", "--json"])
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", "/nonexistent-discovery-path")
        .env("HOME", dir.path().join("nonexistent-home"))
        .env("MRC_AUTH_BINARY", "/must-not-invoke")
        .env("DISCOVERY_CANARY", "environment-secret-not-to-advertise")
        .env("OBSERVATION_SOCKET_PATH", &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: pre_exec installs only a syscall filter before exec; no other state.
    unsafe {
        command.pre_exec(|| deny_operation_effects());
    }
    let mut child = command.spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let held_stdin = child.stdin.take().unwrap(); // no EOF; discovery must not read it
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("discovery waited for runtime input");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = std::process::Output {
        status: child.wait().unwrap(),
        stdout: stdout_reader.join().unwrap(),
        stderr: stderr_reader.join().unwrap(),
    };
    drop(held_stdin);
    assert!(out.status.success(), "{:?}: {:?}", out.status, out.stderr);
    assert!(out.stderr.is_empty());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1); // only our socket
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.ends_with('\n'));
    assert_eq!(text.lines().count(), 1);
    assert!(!text.contains("environment-secret-not-to-advertise"));
    assert!(!text.contains(path.to_str().unwrap()));
    assert!(!text.contains("must-not-invoke"));
    let discovery: Discovery = serde_json::from_str(&text).unwrap();
    assert_eq!(discovery.discovery_version, 2);
    assert_eq!(discovery.component.id, "turn");
    assert_eq!(discovery.component.executable, "mrc-turn");
    assert_eq!(discovery.contracts.len(), 1);
    for contract in &discovery.contracts {
        assert_eq!(contract.version, 1);
        assert_eq!(contract.transport, "stdin-json-line");
        assert_eq!(contract.configuration_location, "config");
        assert_eq!(contract.max_input_bytes, 16_777_216);
        assert_eq!(
            contract.max_output_bytes,
            Some(mrc_turn::definitions::MAX_OUTPUT_BYTES + mrc_turn::definitions::MAX_STREAM_BYTES as u64)
        );
        assert_eq!(
            contract.response,
            Some(mrc_turn::contract::response_schema())
        );
        assert_eq!(contract.invocation, ["invoke"]);
        let execution = serde_json::to_value(contract.execution.as_ref().unwrap()).unwrap();
        assert_eq!(execution["requests_per_process"], 1);
        assert_eq!(execution["exits"], serde_json::json!({"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3}));
        assert_eq!(execution["messages"]["schema"], protocol::report::schema());
        assert!(contract.response.as_ref().unwrap()["properties"].get("status").is_none());
        let mut authoritative = mrc_wire_provider::turn::request_schema();
        authoritative["$schema"] =
            serde_json::json!("https://json-schema.org/draft/2020-12/schema");
        assert_eq!(contract.request, authoritative);
        let mut configuration = mrc_wire_provider::turn::configuration_schema();
        configuration["$schema"] =
            serde_json::json!("https://json-schema.org/draft/2020-12/schema");
        assert_eq!(contract.configuration, configuration);
        let props = &contract.request["properties"];
        assert_eq!(props.as_object().unwrap().len(), 10);
        assert_eq!(
            contract.request["required"],
            serde_json::json!(["trace_id", "protocol", "version", "operation", "input", "config"])
        );
        assert_eq!(props["input"]["properties"].as_object().unwrap().len(), 3);
        assert!(props["input"]["properties"]["origin"].is_object());
        for fields in [&props["config"]["properties"], &contract.configuration["properties"]] {
            assert_eq!(fields["compact_threshold"]["default"], 100_000);
            assert_eq!(fields["compact_threshold"]["minimum"], 1_000);
        }
        assert_eq!(
            props["config"]["properties"]["request_timeout_seconds"]["default"],
            mrc_wire_provider::turn::DEFAULT_TIMEOUT_SECONDS
        );
        assert_eq!(
            props["config"]["properties"]["credentials"]["properties"]["access_token"]["x-mrc-sensitive"],
            true
        );
        assert!(props.get("observation").is_none());
        assert_eq!(props["output_targets"]["maxItems"], protocol::output::MAX_TARGETS);
        assert_eq!(
            props["input"]["properties"]["context"]["items"]["oneOf"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_owned_property_metadata(&contract.request);
        assert_owned_property_metadata(&contract.configuration);
    }
}
#[test]
fn discovery_syntax_is_exact_and_never_starts_observation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("observer.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    for args in [
        vec!["describe"],
        vec!["describe", "--json", "extra"],
        vec!["describe", "--json", "--help"],
        vec!["describe", "--json", "--events"],
        vec!["--events", "describe", "--json"],
        vec!["describe", "--json", "--json"],
        vec![
            "--observation-socket-path",
            path.to_str().unwrap(),
            "describe",
            "--json",
        ],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_mrc-turn"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
