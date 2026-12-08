use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn suite_binary_identity() {
    let output = Command::new(env!("CARGO_BIN_EXE_mrc-bubblepicker"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("mrc-bubblepicker {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_and_empty_input() {
    let output = Command::new(env!("CARGO_BIN_EXE_mrc-bubblepicker"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("identifier<TAB>print"));
    let output = Command::new(env!("CARGO_BIN_EXE_mrc-bubblepicker"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
}
#[test]
fn malformed_input_has_no_result() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-bubblepicker"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"not tab separated\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn invalid_display_options() {
    for args in [
        vec!["--delimiter", ""],
        vec!["--delimiter-color", "nonsense"],
        vec!["--delimiter-margin", "\x1b"],
        vec!["--delimiter", "\n"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_mrc-bubblepicker"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}
