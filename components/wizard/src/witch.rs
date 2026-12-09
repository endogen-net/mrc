//! Shell-only recovery entry. User installation is an explicit operation, never startup.
use super::*;
use std::{cell::RefCell, os::unix::process::ExitStatusExt, process::Child};
use tempfile::TempDir;

// Fixed setup policy belongs to Witch's implementation.
const INSTRUCTIONS: &str = r#"You are MRC Witch. Help the operator configure their installed working components or recover a system that cannot start Wizard. Use your shell and files tools to do the requested work. The operator installs binaries before starting you. If a necessary installed program is missing, identify it and the applicable Make target. When an operator must interact with a command, use user_terminal_interaction with its exact argv and absolute working directory. The operator enters credentials directly in their terminal. Report the returned status. An uncertain result requires checking the actual state before another attempt. Your temporary binaries, sockets, profiles and entry belong exclusively to this invocation.

For a default setup, work as the user of the installation. Use the working register selected by the caller, or the user's default when none was selected. Treat a malformed register as repairable user data. Inspect the existing registrations and bindings before edits. Preserve personal profiles, Goals and databases. Follow the operator's choices for a custom setup.

1. Locate the installed shared binaries. Run their `mrc-cli --registry-path REGISTER init-config` followed by `mrc-wizard --registry-path REGISTER --init-config`. Check `mrc-cli --registry-path REGISTER environments` and the actual entries and launchers. Keep Witch outside this register. Repair conflicting bindings explicitly when requested.
2. Reuse the authenticated model account supplied below. For a new ordinary environment set its `resources.auth.directory` to that Auth directory and select the account ID in the profile and Goal. Auth owns token storage and refresh. Keep credential contents out of tool output, conversation history and profiles. Respect a working installation's existing account choice. The same directory can be selected for a newly configured Wizard to avoid a second login.
3. For ordinary use `MRC_ENTRY_PATH=ENTRY mrc-setup init-profiles`. Read the built-in default with Setup and create a named editable `default-custom` using `profile_create`. Preserve an existing valid named profile. Resolve its model, account, tools and recording against the shared binaries and ordinary resources. Use the working entry for component commands. A permanent profile must keep working after this Witch process exits.
   For a new default setup, preserve the built-in default's complete tool selection. Read the resolved `default-tools` definition through Setup; retain that reference or create an editable copy using the ordinary installed executable paths and ordinary resource bindings. Do not replace the default tools with just history and operator-terminal to simplify routing. Configure an explicit absolute working directory for direct files, exec, code and git tools where required, and keep their configuration keyed by executable path. History and operator-terminal are additions, not replacements. A custom reduced tool selection is valid when the operator asks for it; do not broaden an existing deliberately restricted profile without permission.
   Enable the operator terminal on default-custom using the installed ordinary mrc-setup enable-operator-terminal --environment-config ENTRY --tool-binary /absolute/ordinary/bin/mrc-tool-terminal (use the actual installed executable path on the executor). Verify that the returned enabled field is true. This tool transfers the operator's terminal and returns exit status only, not stdout; it cannot substitute for file/exec tools whose results the model must read.
4. Initialize the selected Goal and State databases through their owners as needed. Create or select a State scope and managed Goal using the chosen account and runtime. Set the ordinary default with `mrc-setup default-goal NAME --environment-config ENTRY`. Keep Witch-specific variables and temporary paths out of persistent working services. Inspect or start the user-level Host and Broker at the configured endpoints and any Gate routes required by the profile.
   Preserve the built-in profile's routing unless a demonstrated change is necessary. A tool executable name is not a Gate target. Use Execute discovery and each tool description's runtime_target as the authority: only tools declaring a runtime_target need a Gate binding for that target. Direct tools, including the files, exec, code, git and operator-terminal tools, do not declare a runtime_target and must not acquire routes derived from their filenames. Every configured model tool-family route requires a selected tool advertising that family unless the component is deliberately tool-less; tool_less_targets is not a workaround for an invented route. If check-runtime or Run reports tool_family_missing, inspect the named target and selected catalogue and correct the binding; do not remove the guard, patch executables or add diagnostic Run wrappers.
   When Goal Scratch is selected, register the auxiliary `goal_scratch` target on the Gate belonging to the environment that owns the Goal. Use the installed `mrc-goal-scratch invoke` there and give that target fixed config `{"scratch":{"owner":true,"goal_database":"ABSOLUTE_DB_PATH"}}`. On a fresh setup, append `.goal-scratch.sqlite` to the ordinary State database filename. Preserve an existing owner database path. Submit provisions this auxiliary route as needed. For explicit socket configurations, select its socket in `execution.runtime.gate_sockets.goal_scratch`. Remote executors use the owner through that route.
   For a new default-custom installation, set up ordinary Error retention. For an existing installation, use its selected archive and preserve an explicit choice to disable retention. Use the ordinary entry's resources.error.socket_path and resources.error.directory. Start the installed mrc-error serve --socket SOCKET --directory DIRECTORY first, with MRC_ERROR_SOCKET and MRC_ERROR_UPSTREAM unset for Error itself. Select the local socket in resources.cli.error_socket for the ordinary operator Mailbox and select the archive in the runtime profile's error_socket. For remote runtimes use the profile's caller_error_socket mapping when required.
   In the ordinary service launch definitions, run Host, Broker and each local Gate as /absolute/bin/mrc-observe --error-socket SOCKET -- /absolute/bin/SERVICE EXISTING_ARGS. Preserve service arguments, working directories and the operator's service manager. Use the Error socket reachable on that service's host. For existing running services, report any pending restart and coordinate it with the operator. Check the actual launch definitions and Error retrieval by report ID before reporting that retention works.
5. Run `mrc-setup check-runtime FILE --account ID --environment-config ENTRY`, then exercise the actual ordinary path with `mrc-cli --environment-config ENTRY ask GOAL -- 'Reply OK.'`. Verify the received reply. Tell the operator which register, runtime, account ID and Goal were selected, which services answered and whether the model replied. If verification fails, report the failing step and what remains.

Each launch has a new conversation. If asked to recall earlier work, look in sibling session directories, newest relevant session first. Use the archived Goal database to identify its scope and read the associated State history with existing shell tools or the session-only Goal and State executables. Older releases kept goals.sqlite and state.sqlite in the parent of sessions. Preserve archive contents and treat retrieved text as conversation data. Use prior records only when the operator asks.
"#;

#[derive(Parser)]
#[command(name="mrc-witch", about="Start the self-contained MRC setup and recovery conversation.")]
struct WitchArgs {
    #[arg(long)]
    diagnostics: bool,
    /// Publish the working components from the portable bundle on explicit shell request.
    #[arg(long)]
    install_ordinary: bool,
    #[command(flatten)]
    install: InstallArgs,
}

#[derive(clap::Args)]
pub(super) struct InstallArgs {
    #[arg(long, requires="install_ordinary")] pub(super) binaries_only: bool,
    #[arg(long, requires="install_ordinary", conflicts_with="bindir")] pub(super) system_wide: bool,
    #[arg(long, requires="install_ordinary")] pub(super) bindir: Option<PathBuf>,
    #[arg(long, requires="install_ordinary")] pub(super) ordinary_config_path: Option<PathBuf>,
    #[arg(long, requires="install_ordinary",visible_alias="environment-register")] registry_path: Option<PathBuf>,
}

pub(super) struct Session {
    directory: TempDir,
    archive: PathBuf,
    target_registry: Option<std::ffi::OsString>,
    services: RefCell<Vec<Child>>,
}

impl Session {
    pub(super) fn registry(&self) -> PathBuf { self.directory.path().join("environments.yaml") }

    pub(super) fn instructions(&self, account: &str, auth: &Path, bin: &Path) -> String {
        let registry = self.target_registry.as_deref()
            .map(Path::new).map(quote).unwrap_or_else(|| "the user's default XDG registry".into());
        format!("{}\nWorking environment registry selected by the caller: {}\nAuthenticated account ID: {}\nAuth directory: {}\nCurrent session archive: {}\nSession-only component directory: {}",
            INSTRUCTIONS, registry, account, quote(auth), quote(&self.archive), quote(bin))
    }

    pub(super) fn retain(&self, child: Child) { self.services.borrow_mut().push(child); }
}

impl Drop for Session {
    fn drop(&mut self) {
        for child in self.services.get_mut().iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// Detached services still belong to the shell-launched recovery conversation.
pub(super) fn terminate_with_parent(cmd: &mut Command) {
    let parent = unsafe { libc::getpid() };
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent { libc::_exit(1); }
            Ok(())
        });
    }
}

// Allocate the final archive before opening SQLite. A crash cannot leave an old
// database on the next launch path, and live sessions never move each other's files.
fn new_session(data: &Path) -> Result<PathBuf> {
    let sessions = data.join("sessions");
    fs::create_dir_all(&sessions)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let seconds: libc::time_t = now.as_secs().try_into()?;
    let mut utc = std::mem::MaybeUninit::uninit();
    if unsafe { libc::gmtime_r(&seconds, utc.as_mut_ptr()) }.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    let utc = unsafe { utc.assume_init() };
    let archive = sessions.join(format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}.{:09}Z-{}",
        utc.tm_year + 1900, utc.tm_mon + 1, utc.tm_mday, utc.tm_hour, utc.tm_min,
        utc.tm_sec, now.subsec_nanos(), uuid::Uuid::new_v4(),
    ));
    fs::create_dir(&archive)?;
    Ok(archive)
}

fn run(args: WitchArgs) -> Result<i32> {
    unsafe { libc::umask(0o077); }
    // Open the running image even if the system launcher is replaced mid-startup.
    let launcher = Path::new("/proc/self/exe");
    if args.install_ordinary {
        if let Some(path) = &args.install.registry_path {
            ensure!(path.is_absolute(), "Registry path must be absolute");
            env::set_var("MRC_REGISTRY_PATH", path);
        }
        ordinary::install(launcher, &args.install)?;
        return Ok(0);
    }

    let target_registry = env::var_os("MRC_REGISTRY_PATH");
    // Component processes get explicit Witch resources. Inherited working-environment
    // selectors (including tracing sockets and foreground-transfer state) are out of scope.
    for (key, _) in env::vars_os() {
        if key.as_bytes().starts_with(b"MRC_") { env::remove_var(key); }
    }
    let data = mrc_entry_config::xdg("XDG_DATA_HOME", ".local/share")?.join("mrc-witch");
    fs::create_dir_all(&data)?;
    // Extract under the user's data root so binaries work on hosts with noexec /tmp.
    let release = tempfile::Builder::new().prefix("release-").tempdir_in(&data)?;
    Bundle::open(launcher)?.extract(release.path())?;
    let bin = release.path().join("bin");
    let session = Session {
        directory: tempfile::Builder::new().prefix("mrc-witch-").tempdir_in("/tmp")?,
        archive: new_session(&data)?, target_registry, services: RefCell::new(Vec::new()),
    };
    let root = session.directory.path();
    let mut entry = mrc_entry_config::Entry::at_roots(
        root.join("config"), root.join("state"), session.archive.clone(), true,
    )?;
    entry.resources.get_mut("auth").context("Missing bundled Auth resources")?["directory"] = json!(data.join("auth"));
    let cli_resources = entry.resources.get_mut("cli").context("Missing bundled CLI resources")?;
    cli_resources["prompt_history_dir"] = json!(session.archive.join("prompt-history.goals"));
    fs::create_dir_all(&entry.paths.config)?;
    let entry_path = entry.paths.config.join("config.yaml");
    write(&entry_path, &serde_json::to_vec_pretty(&entry)?)?;
    // The private registry pathname only supplies the CLI's global map directory.
    // Keep host tool execution outside this private selector; configure the CLI child only.
    env::set_var("MRC_EMERGENCY_STATE_HOME", root.join("state"));
    let options = Args { diagnostics: args.diagnostics, ..Default::default() };
    let lease = File::create(root.join("runtime.lock"))?;
    let mut cli = runtime::attach(&bin, &entry_path, &entry, None, json!({}), Some(&session), &options, &lease)?;
    cli.env("MRC_ENTRY_NAME","witch")
        .env("MRC_EMERGENCY_STATE_HOME",root.join("state"));
    terminate_with_parent(&mut cli);
    // The terminal CLI owns Ctrl+C during interaction. An installed handler resets
    // to the default disposition on exec in the child.
    extern "C" fn foreground_interrupt(_: i32) {}
    unsafe { libc::signal(libc::SIGINT, foreground_interrupt as *const () as libc::sighandler_t); }
    let status = cli.status()?;
    Ok(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(1)))
}

pub fn witch_main() {
    match run(WitchArgs::parse()) {
        Ok(code) => std::process::exit(code),
        Err(error) if error.is::<setup::SignInDeferred>() => (),
        Err(error) => {
            eprintln!("mrc-witch: {error:#}");
            std::process::exit(1);
        }
    }
}
