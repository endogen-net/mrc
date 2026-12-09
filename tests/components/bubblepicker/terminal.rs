#[test]
fn real_terminal_contract() {
    let output = std::process::Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/components/bubblepicker/terminal.py"))
        .arg(env!("CARGO_BIN_EXE_mrc-bubblepicker"))
        .output()
        .expect("Python 3 is required for controlling-terminal integration tests");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
