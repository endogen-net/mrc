//! Focused executable discovery checks; no real credentials or provider access.
use mrc_discovery_protocol::{Contract, Discovery};
use serde_json::Value;
use std::{
    io::Read,
    os::unix::net::UnixListener,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn executable() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mrc-auth"))
}
fn contract<'a>(discovery: &'a Discovery, name: &str) -> &'a Contract {
    discovery
        .contracts
        .iter()
        .find(|c| c.id == name)
        .expect("missing advertised operation")
}
fn describe() -> Discovery {
    let output = executable()
        .args(["describe", "--json"])
        .env_clear()
        .env("PATH", "/nonexistent")
        .output()
        .unwrap();
    assert!(output.status.success(), "discovery failed; output withheld");
    assert!(output.stderr.is_empty());
    assert_eq!(output.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    assert_eq!(output.stdout.last(), Some(&b'\n'));
    serde_json::from_slice(&output.stdout).expect("invalid discovery JSON")
}
fn wait_bounded(child: &mut Child) {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "discovery failed; output withheld");
            return;
        }
        if start.elapsed() > Duration::from_secs(3) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("discovery waited for runtime input/effects");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn discovery_advertises_complete_cli_and_owned_fields() {
    let discovery = describe();
    assert_eq!(discovery.discovery_version, 2);
    assert_eq!(discovery.component.id, "auth");
    assert_eq!(discovery.component.executable, "mrc-auth");
    let names: Vec<_> = discovery.contracts.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        names,
        [
            "account_query",
            "default_get",
            "default_set",
            "account_default_get",
            "account_default_set",
            "rename",
            "login",
            "status",
            "logout",
            "credentials",
            "check",
            "describe",
            "help",
            "version",
            "help-command"
        ]
    );
    let credentials = contract(&discovery, "credentials");
    assert_eq!(credentials.invocation, ["invoke"]);
    assert_eq!(credentials.request, mrc_auth::input::schema("credentials").unwrap());
    assert_eq!(credentials.max_input_bytes, mrc_auth::input::MAX_REQUEST_BYTES as u64);
    for name in ["account_query", "default_get", "default_set", "account_default_get", "account_default_set", "rename", "status", "check", "credentials", "logout"] {
        let c = contract(&discovery, name);
        assert_eq!(c.request, mrc_auth::input::schema(name).unwrap());
        assert_eq!(c.invocation, ["invoke"]);
        assert_eq!(c.max_output_bytes, Some(mrc_auth::output::MAX_RESPONSE_BYTES as u64));
        assert_eq!(c.response, Some(mrc_auth::output::schema(name)));
        assert_eq!(c.max_input_bytes, mrc_auth::input::MAX_REQUEST_BYTES as u64);
    }
    let login = contract(&discovery, "login");
    assert_eq!(login.request["properties"]["port"]["default"], 0);
    assert_eq!(login.request["properties"]["port"]["maximum"], 65535);
    assert_eq!(login.request["properties"]["enable_plan"]["default"], false);
    assert_eq!(
        login.request["properties"]["callback_url"]["x-mrc-sensitive"],
        true
    );
    assert_eq!(login.max_input_bytes, 20 * 1024);
    for name in ["login"] {
        let c = contract(&discovery, name);
        assert_eq!(c.configuration_location, "argv-and-environment");
        for field in [
            "directory",
            "observation_socket_path",
            "XDG_CONFIG_HOME",
            "HOME",
        ] {
            assert_eq!(
                c.configuration["properties"][field],
                c.request["properties"][field]
            );
            assert!(
                c.configuration["properties"][field]
                    .get("default")
                    .is_none()
            );
        }
        for property in c.request["properties"].as_object().unwrap().values() {
            assert!(property["description"].is_string());
            assert!(property["x-mrc-sensitive"].is_boolean());
        }
        assert_eq!(c.request["additionalProperties"], false);
    }
    let discovery_contract = contract(&discovery, "describe");
    assert_eq!(discovery_contract.configuration_location, "none");
    assert!(
        discovery_contract.configuration["properties"]
            .as_object()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn discovery_needs_no_stdin_environment_storage_or_executables() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home-must-not-be-created");
    let mut child = executable()
        .args(["describe", "--json"])
        .env_clear()
        .env("PATH", "/nonexistent")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", "relative-private-config")
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep stdin open with no bytes/EOF: discovery cannot depend on it.
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    wait_bounded(&mut child);
    let bytes = reader.join().unwrap();
    let _: Discovery = serde_json::from_slice(&bytes).unwrap();
    let mut stderr = Vec::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut stderr)
        .unwrap();
    assert!(stderr.is_empty());
    assert!(!home.exists());
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);

    // Even an invalid preexisting canonical store must remain unread and unchanged.
    let directory = temp.path().join("mrc/auth");
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("credentials.json");
    std::fs::write(&file, b"INVALID-SYNTHETIC-STORE").unwrap();
    let output = executable()
        .args(["describe", "--json"])
        .env_clear()
        .env("XDG_CONFIG_HOME", temp.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), b"INVALID-SYNTHETIC-STORE");
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
}

#[test]
fn invalid_discovery_rejects_before_observation_and_auth_effects() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("observer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let directory = temp.path().join("must-not-exist");
    let invalid = [
        vec!["describe"],
        vec!["describe", "--json", "--json"],
        vec!["describe", "--json", "extra"],
        vec!["describe", "--help"],
        vec!["describe", "--json", "--help"],
        vec!["--version", "describe", "--json"],
        vec![
            "describe",
            "--json",
            "--observation-socket-path",
            socket.to_str().unwrap(),
        ],
        vec![
            "--directory",
            directory.to_str().unwrap(),
            "describe",
            "--json",
        ],
    ];
    for args in invalid {
        let output = executable().args(args).env_clear().output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&stderr).unwrap()["code"],"invalid_cli");
        assert!(!stderr.contains(socket.to_str().unwrap()));
        assert!(!stderr.contains(directory.to_str().unwrap()));
    }
    // Clap informational paths accept globals but bypass their semantic setup.
    let discovery = describe();
    for name in ["help", "version", "help-command"] {
        let c = contract(&discovery, name);
        assert_eq!(c.configuration_location, "argv");
        assert!(
            c.configuration["properties"]["observation_socket_path"]
                .get("x-mrc-runtime-constraints")
                .is_none()
        );
    }
    for flag in ["--help", "--version", "help"] {
        let output = executable()
            .args([
                "--directory",
                "relative-private-config",
                "--observation-socket-path",
                socket.to_str().unwrap(),
                flag,
            ])
            .env_clear()
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
    }
    assert!(!directory.exists());
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

#[test]
fn definitions_agree_with_cli_defaults_bounds_and_configuration_rejection() {
    let discovery = describe();
    let login = contract(&discovery, "login");
    let matches = mrc_auth::definitions::command()
        .try_get_matches_from(["mrc-auth", "login"])
        .unwrap();
    let sub = matches.subcommand_matches("login").unwrap();
    assert_eq!(
        Value::from(*sub.get_one::<u16>("port").unwrap()),
        login.request["properties"]["port"]["default"]
    );
    assert_eq!(
        Value::from(sub.get_flag("enable_plan")),
        login.request["properties"]["enable_plan"]["default"]
    );
    for port in ["-1", "65536", "not-a-port"] {
        assert!(
            mrc_auth::definitions::command()
                .try_get_matches_from(["mrc-auth", "login", "--port", port])
                .is_err()
        );
    }
    for args in [
        vec!["credentials", "synthetic-account"],
        vec!["check"],
        vec!["logout"],
    ] {
        assert!(
            mrc_auth::definitions::command()
                .try_get_matches_from(std::iter::once("mrc-auth").chain(args))
                .is_err()
        );
    }
    for args in [vec!["credentials", "synthetic-account", "--json"], vec!["invoke", "--directory", "relative"], vec!["invoke", "--observation-socket-path", "relative"]] {
        let output = executable().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}
