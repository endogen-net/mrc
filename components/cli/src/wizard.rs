//! Terminal handoff to a detachable Wizard client. Its host is independently owned.
use crate::failure::Failure;
use std::{
    path::Path,
    process::{ExitStatus, Stdio},
};

pub fn spawn(binary: &Path) -> Result<tokio::process::Child, Failure> {
    spawn_context(binary, None)
}

pub fn spawn_context(
    binary: &Path,
    context: Option<&Path>,
) -> Result<tokio::process::Child, Failure> {
    spawn_bound(binary, context, None)
}

/// Operational configuration is independent of the reference-only investigation.
pub fn spawn_bound(
    binary: &Path,
    context: Option<&Path>,
    tools: Option<&Path>,
) -> Result<tokio::process::Child, Failure> {
    spawn_selected(binary, None, context, tools,None)
}

/// Goal resolution belongs to the client; association and investigation are separate.
pub fn spawn_goal(
    binary: &Path,
    goal_id: &str,
    entry: Option<&Path>,
    context: &Path,
    tools: Option<&Path>,
) -> Result<tokio::process::Child, Failure> {
    use protocol::validation::Validate;
    protocol::interfaces::wizard::Conversation::Goal { id: goal_id.into() }
        .validate().map_err(|_| Failure::new("wizard_context_invalid", false))?;
    spawn_selected(binary, Some(goal_id), Some(context), tools,entry)
}

/// Empty argument selects the current Goal; the full remainder is an explicit reference.


pub fn spawn_selected(
    binary: &Path,
    goal_id: Option<&str>,
    context: Option<&Path>,
    tools: Option<&Path>,
    ordinary_entry:Option<&Path>,
) -> Result<tokio::process::Child, Failure> {
    let mut command = tokio::process::Command::new(binary);
    command.env_remove("MRC_SOURCE_HANDOFF").env_remove("MRC_ENTRY_PATH").env_remove("MRC_ENTRY_NAME");
    command.arg("--persistent");
    if let Some(path)=ordinary_entry {command.arg("--ordinary-config-path").arg(path);}
    if let Some(id) = goal_id { command.arg("--goal-id").arg(id); }
    if let Some(path) = context {
        command.arg("--investigation-context").arg(path);
    }
    if let Some(path) = tools {
        if !path.is_absolute() {
            return Err(Failure::new("wizard_configuration_invalid", false)
                .context("validation", "Wizard tools configuration must be absolute"));
        }
        command.arg("--tools-config").arg(path);
    }
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Failure::new("wizard_launch_failed", false).native_error(&e))
}
/// Shell entry opens a global conversation, without querying source services.
pub async fn registered_session(
    dest: &mrc_entry_config::collection::Destination,
    source: Option<(&Path, Option<String>)>,
    tools: Option<&Path>,
) -> Result<i32, Failure> {
    use protocol::interfaces::handoff::{Handoff, Origin};
    if tools.is_some_and(|path| !path.is_absolute()) {
        return Err(Failure::new("wizard_configuration_invalid", false)
            .context("validation", "Wizard tools configuration must be absolute"));
    }
    let handoff = source.map(|(path, name)| crate::foreground::write_context(&Handoff {
        entry_name: name,
        entry_path: path.to_owned(),
        tools_config: tools.map(Path::to_owned),
        origin: Origin {
            version: 1, goal: None, activity_id: None, host_socket: None, broker_socket: None,
            interfaces: Default::default(), runtime_directory: String::new(), error_socket: None,
        },
    })).transpose()?;
    let mut child = if let Some(file) = &handoff {
        crate::foreground::spawn_runtime("wizard", dest, file.path())?
    } else {
        // A Wizard-only installation can launch before any source entry exists.
        let mut command = crate::foreground::launcher("wizard", dest)?;
        if let Some(tools) = tools {
            command.arg("--tools-config").arg(tools);
        }
        command.spawn().map_err(|e| Failure::new("spawn_failed", false)
            .context("launcher", &dest.launcher).native(e))?
    };
    let status = child.wait().await.map_err(|e| Failure::new("wizard_wait_failed", false).native(e))?;
    Ok(exit_code(status))
}

pub fn exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(1))
}
pub async fn session(binary: &Path) -> Result<i32, Failure> {
    session_bound(binary, None).await
}
pub async fn session_bound(binary: &Path, tools: Option<&Path>) -> Result<i32, Failure> {
    session_selected(binary,tools,None).await
}
pub async fn session_selected(binary:&Path,tools:Option<&Path>,entry:Option<&Path>)->Result<i32,Failure>{
    let status = spawn_selected(binary,None,None,tools,entry)?
        .wait()
        .await
        .map_err(|e| Failure::new("wizard_wait_failed", false).native_error(&e))?;
    Ok(exit_code(status))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn foreground_child_settles_and_reports_exit_without_runtime_services() {
        assert_eq!(session(Path::new("/usr/bin/true")).await.unwrap(), 0);
        assert_ne!(session(Path::new("/usr/bin/false")).await.unwrap(), 0);
        assert!(session(Path::new("/missing/mrc-wizard")).await.is_err());
    }
}

/// Private handoff file lives until the foreground child has settled. Not stdin/argv evidence.
pub fn context_file(
    context: &protocol::interfaces::wizard::Investigation,
) -> Result<tempfile::NamedTempFile, Failure> {
    use protocol::validation::Validate;
    context
        .validate()
        .map_err(|_| Failure::new("wizard_context_invalid", false))?;
    crate::foreground::write_context(context)
}
#[cfg(test)]
mod handoff_tests {
    use super::*;
    use protocol::interfaces::wizard::*;
    #[test]
    fn context_is_private_reference_only_and_removed_after_handoff() {
        use std::os::unix::fs::PermissionsExt;
        let context = Investigation {
            version: 1,
            goal: Some(GoalReference {
                session_id:None,
                id: "goal".into(),
                name: "/goal".into(),
                runtime: "test".into(),
                scope_id: "scope".into(),
                account: None,
            }),
            activity_id: None,
            host_socket: None,
            broker_socket: None,
            interfaces: Default::default(),
            runtime_directory: String::new(),
            error_socket: None,
        };
        let file = context_file(&context).unwrap();
        let path = file.path().to_owned();
        assert_eq!(
            file.as_file().metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        let value: serde_json::Value = serde_json::from_reader(file.reopen().unwrap()).unwrap();
        assert_eq!(value["goal"]["id"], "goal");
        assert!(value.get("transcript").is_none());
        drop(file);
        assert!(!path.exists());
    }
    #[tokio::test]
    async fn global_child_reuses_plain_persistent_launch_without_goal_or_context() {
        use std::os::unix::fs::PermissionsExt;
        let d=tempfile::tempdir().unwrap();let script=d.path().join("wizard");
        std::fs::write(&script,b"#!/bin/sh\n[ \"$#\" = 1 ] && [ \"$1\" = --persistent ]\n").unwrap();
        std::fs::set_permissions(&script,std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(spawn_bound(&script,None,None).unwrap().wait().await.unwrap().success());
    }
    #[tokio::test]
    async fn child_receives_context_path_without_consuming_terminal_input() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let script = d.path().join("wizard");
        std::fs::write(
            &script,
            b"#!/bin/sh\n[ \"$1\" = --persistent ] && [ \"$2\" = --investigation-context ] && [ \"$3\" = /example/context ]\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            spawn_context(&script, Some(Path::new("/example/context")))
                .unwrap()
                .wait()
                .await
                .unwrap()
                .success()
        );
    }
}
