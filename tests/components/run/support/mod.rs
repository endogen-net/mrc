use std::{
    path::{Path, PathBuf},
    process::Command,
};

// Executable integration must exercise current source, not installed/stale releases.
pub fn root() -> &'static Path {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_owned();
        // Suite callers build the selected shared target before executable tests.
        if std::env::var_os("CARGO_TARGET_DIR").is_some() { return root; }
        for component in ["execute", "turn", "tools/exec", "tools/artifact", "runtime-gate", "artifact", "state"] {
            let output = Command::new(env!("CARGO"))
                .args(["build", "--locked", "--manifest-path"])
                .arg(root.join(component).join("Cargo.toml"))
                .arg("--target-dir")
                .arg(root.join(component).join("target"))
                .output()
                .expect("build selected executable");
            assert!(
                output.status.success(),
                "{component} build failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        root
    })
    .as_path()
}

/// Select freshly built suite binaries when a shared target directory is supplied.
pub fn binary(relative:&str)->PathBuf {
    let root=root();
    if let Some(target)=std::env::var_os("CARGO_TARGET_DIR") {
        let path=PathBuf::from(target).join("debug").join(Path::new(relative).file_name().unwrap());
        assert!(path.is_file(),"build selected suite binary first: {}",path.display());path
    } else {root.join(relative)}
}
