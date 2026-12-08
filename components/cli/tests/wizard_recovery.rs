//! Recovery shortcut must not depend on readable ordinary preferences.
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn explicit_binary_bypasses_broken_preferences_and_keeps_explicit_tools() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config/mrc");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.yaml"), "[malformed: yaml\n").unwrap();
    fs::write(config.join("runtimes.yaml"), "default: unknown\nruntimes: {}\n").unwrap();
    let binary = root.path().join("recovery");
    let received = root.path().join("received");
    fs::write(&binary, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$RECEIVED\"\nexit 23\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let tools = root.path().join("tools.json");
    let status = Command::new(env!("CARGO_BIN_EXE_mrc-cli"))
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_STATE_HOME", root.path().join("state"))
        .env("RECEIVED", &received)
        .arg("--wizard-tools-config").arg(&tools)
        .arg("wizard").arg("--binary").arg(&binary)
        .status().unwrap();
    assert_eq!(status.code(), Some(23));
    assert_eq!(fs::read_to_string(received).unwrap(),
               format!("--persistent\n--tools-config\n{}\n", tools.display()));
}
