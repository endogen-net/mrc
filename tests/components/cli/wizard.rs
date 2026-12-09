//! Direct wizard handoff needs no ordinary runtime services or configuration.
use std::{io::Write,os::unix::fs::PermissionsExt,process::{Command,Stdio}};
fn launch(configured: bool) {
    let dir=tempfile::tempdir().unwrap();
    let bin=dir.path().join("wizard");
    std::fs::write(&bin,b"#!/usr/bin/python3\nimport sys\nassert sys.stdin.readline().strip() == '/quit'\nprint('standalone-wizard-finished')\nsys.exit(7)\n").unwrap();
    std::fs::set_permissions(&bin,std::fs::Permissions::from_mode(0o700)).unwrap();
    let config=dir.path().join("config/mrc");std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.yaml"),if configured {format!("paths: {{config: {0}, state: {0}, data: {0}}}\nwizard_binary: {1}\n",config.display(),bin.display())} else {"invalid: [\n".into()}).unwrap();
    let mut cmd=Command::new(env!("CARGO_BIN_EXE_mrc-cli"));cmd.arg("wizard");
    if !configured {cmd.arg("--binary").arg(bin);}
    let mut child=cmd.env("PATH","").env("HOME",dir.path()).env("XDG_CONFIG_HOME",dir.path().join("config"))
        .env("XDG_STATE_HOME",dir.path().join("state")).env_remove("MRC_ERROR_SOCKET")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"/quit\n").unwrap();
    let result=child.wait_with_output().unwrap();
    assert_eq!(result.status.code(),Some(7),"{}",String::from_utf8_lossy(&result.stderr));
    assert!(String::from_utf8_lossy(&result.stdout).contains("standalone-wizard-finished"));
}
#[test] fn explicit_wizard_launch_bypasses_broken_ordinary_configuration(){launch(false);}
#[test] fn wizard_binary_preference_selects_foreground_executable(){launch(true);}
