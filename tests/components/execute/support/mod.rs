use serde_json::Value;
use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::OnceLock,
};
/// Tests build the independent Artifact executable, never link its implementation.
pub fn artifact_binary() -> PathBuf {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY
        .get_or_init(|| {
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../artifact/Cargo.toml");
            let output = Command::new(env!("CARGO"))
                .args(["build", "--locked", "--offline", "--manifest-path"])
                .arg(&manifest)
                .output()
                .expect("build Artifact executable");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from)
                .unwrap_or_else(||manifest.parent().unwrap().join("target"))
                .join("debug/mrc-artifact")
                .canonicalize()
                .unwrap()
        })
        .clone()
}
pub fn artifact_request(request: Value) -> Value {
    let mut child = Command::new(artifact_binary())
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{request}\n").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
