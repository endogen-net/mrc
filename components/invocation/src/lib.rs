//! Component launch transport. No domain requests, storage, retries or output routing.
//! Callers retain their exchange limits and validate their public products.
#[cfg(feature = "forward")]
pub mod forward;
pub mod unix_socket;

use protocol::{interfaces::ssh::Connection, validation::{Invalid, Validate}};
use std::{path::Path, process::Command};

/// Construct discovery on the independently callable route, never by inferring
/// access from another component's SSH address. The caller owns bounded exchange,
/// contract/role validation and result handling, just as for ordinary invocation.
pub fn describe_command(endpoint: &protocol::interfaces::invocation::Endpoint, cwd: Option<&Path>) -> Result<Command, Invalid> {
    endpoint.validate()?;
    let selected = endpoint.client_endpoint();
    command(&selected.command, &selected.discovery_args(), selected.ssh.as_ref(), cwd)
}

fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Construct a local or OpenSSH-backed command. Cwd belongs to the target host.
/// Request bytes never appear in argv: callers provide piped stdin as usual.
/// Killing the returned SSH process cannot confirm settlement of remote effects.
pub fn command(binary: &Path, args: &[String], ssh: Option<&Connection>, cwd: Option<&Path>) -> Result<Command, Invalid> {
    let selection=observation::RetentionSelection::from_env().map_err(|_|Invalid("invalid Error selection"))?;
    command_selected(binary,args,ssh,cwd,&selection)
}
/// Explicit composition selection; host-local paths are never exported to SSH.
pub fn command_selected(binary:&Path,args:&[String],ssh:Option<&Connection>,cwd:Option<&Path>,selection:&observation::RetentionSelection)->Result<Command,Invalid>{
    if args.iter().any(|a| a.contains('\0')) { return Err(Invalid("invalid invocation argument")); }
    let mut command = if let Some(ssh) = ssh {
        ssh.validate()?;
        let binary = binary.to_str().ok_or(Invalid("UTF-8 executable required"))?;
        protocol::interfaces::invocation::absolute(binary)?;
        let mut remote = String::new();
        if let Some(cwd) = cwd {
            let cwd = cwd.to_str().ok_or(Invalid("UTF-8 cwd required"))?;
            protocol::interfaces::invocation::absolute(cwd)?;
            remote.push_str(&format!("cd -- {} && ", quote(cwd)));
        }
        remote.push_str("exec env -u MRC_ERROR_SOCKET -u MRC_ERROR_UPSTREAM ");
        if selection.enabled(){remote.push_str("MRC_ERROR_UPSTREAM=1 ");}
        remote.push_str(&quote(binary));
        for arg in args { remote.push(' '); remote.push_str(&quote(arg)); }
        let mut c = Command::new(&ssh.ssh_binary);
        // Force protocol-safe one-shot operation; do not inherit multiplexing,
        // terminal, forwarding, backgrounding or stdin-discarding options.
        c.args(["-F"]).arg(&ssh.config_file)
            .args(["-T", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes",
                "-oControlMaster=no", "-oControlPath=none", "-oClearAllForwardings=yes",
                "-oForwardAgent=no", "-oRequestTTY=no", "-oStdinNull=no", "-oForkAfterAuthentication=no",
                "-oRemoteCommand=none", "--"])
            .arg(&ssh.destination).arg(remote);
        c
    } else {
        if binary.as_os_str().as_encoded_bytes().contains(&0) { return Err(Invalid("invalid executable")); }
        let mut c = Command::new(binary);
        c.args(args);
        if let Some(cwd) = cwd { c.current_dir(cwd); }
        c
    };
    selection.configure_local(&mut command);
    // Stdio/lifetime are supplied by the caller's bounded exchange adapter.
    Ok(command)
}

/// OpenSSH reserves 255 for transport errors; remote settlement is not confirmed.
/// A remote program may itself return 255, so this is deliberately conservative.
pub fn transport_lost(ssh: Option<&Connection>, exit: Option<i32>) -> bool {
    ssh.is_some() && exit == Some(255)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::Stdio;
    #[test]
    fn local_preserves_argument_boundaries_and_cwd() {
        let mut c = command(Path::new("/bin/pwd"), &[], None, Some(Path::new("/tmp"))).unwrap();
        assert_eq!(c.output().unwrap().stdout, b"/tmp\n");
    }
    #[test]
    fn remote_command_is_shell_quoted_and_input_stays_on_stdin() {
        // Emulate SSH's final remote shell invocation, not its network/auth layer.
        let ssh = Connection { ssh_binary: "/bin/sh".into(), destination: "server1".into(), config_file: "/dev/null".into() };
        let args = vec!["-c".into(), "printf '%s\\n' \"$1\"; cat".into(), "fixture".into(), "'; touch /must-not-exist; $HOME\n".into()];
        let c = command(Path::new("/bin/sh"), &args, Some(&ssh), Some(Path::new("/tmp"))).unwrap();
        let remote = c.get_args().last().unwrap().to_owned();
        let mut child = Command::new("/bin/sh").arg("-c").arg(remote).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"request bytes\n").unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        assert_eq!(result.stdout, format!("{}\nrequest bytes\n", args[3]).as_bytes());
    }
    #[test]
    fn invalid_remote_configuration_is_rejected_before_spawn() {
        let ssh = Connection { ssh_binary: "/usr/bin/ssh".into(), destination: "-bad".into(), config_file: "/dev/null".into() };
        assert!(command(Path::new("/bin/true"), &[], Some(&ssh), None).is_err());
    }
    #[test]
    #[ignore = "requires explicit MRC_TEST_SSH_CONFIG and MRC_TEST_SSH_HOST"]
    fn real_ssh_exchange_and_remote_discovery() {
        let ssh = Connection {
            ssh_binary:"/usr/bin/ssh".into(),
            destination:std::env::var("MRC_TEST_SSH_HOST").expect("SSH destination"),
            config_file:std::env::var("MRC_TEST_SSH_CONFIG").expect("SSH config").into(),
        };
        let args = vec!["-c".into(), "printf '%s\\n' \"$PWD\"; printf diagnostic >&2; cat; exit 7".into()];
        let mut child = command(Path::new("/bin/sh"),&args,Some(&ssh),Some(Path::new("/tmp"))).unwrap()
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"{\"request\":\"bytes stay on stdin\"}\n").unwrap();
        let result=child.wait_with_output().unwrap();
        assert_eq!(result.status.code(),Some(7));
        assert_eq!(result.stdout,b"/tmp\n{\"request\":\"bytes stay on stdin\"}\n");
        assert_eq!(result.stderr,b"diagnostic");
        if let Ok(binary)=std::env::var("MRC_TEST_REMOTE_COMPONENT") {
            let result=command(Path::new(&binary),&["describe".into(),"--json".into()],Some(&ssh),None).unwrap().output().unwrap();
            assert!(result.status.success(),"remote discovery failed");
            let discovery=protocol::codec::decode::<protocol::Discovery>(&result.stdout[..result.stdout.len()-1],16*1024*1024).unwrap();
            assert_eq!(discovery.component.id,"execute");
        }
    }

}

pub mod archive;

pub mod observation;

mod retention_failure;

pub mod installation;

pub mod dependency_records;
pub mod failure;
#[cfg(feature = "exchange")]
pub mod exchange;
