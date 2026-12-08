//! Isolate the observing test process, not just fixture children. Re-exec the
//! exact test without inherited retention; never mutate parallel tests' environment.
pub fn without_inherited_retention(test: &str) -> bool {
    if std::env::var_os("MRC_ERROR_SOCKET").is_none()
        && std::env::var_os("MRC_ERROR_UPSTREAM").is_none() {return false;}
    let output=std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact",test,"--include-ignored","--nocapture"])
        .env_remove("MRC_ERROR_SOCKET").env_remove("MRC_ERROR_UPSTREAM")
        .output().expect("isolated test process");
    assert!(output.status.success(),"isolated {test} failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"),"exact test did not run: {}",String::from_utf8_lossy(&output.stdout));
    true
}
