//! Shell-only recovery entry. User installation is an explicit operation, never startup.
use super::*;
use std::{cell::RefCell, os::unix::process::ExitStatusExt, process::Child};
use tempfile::TempDir;

// Fixed setup policy belongs to Witch's implementation.
const INSTRUCTIONS: &str = r#"You are MRC Witch. Help the operator configure their installed working components or recover a system that cannot start Wizard. Use your shell and files tools to do the requested work. The operator installs binaries before starting you. If a necessary installed program is missing, identify it and the applicable Make target. When an operator must interact with a command, use user_terminal_interaction with its exact argv and absolute working directory. The operator enters credentials directly in their terminal. Report the returned status. An uncertain result requires checking the actual state before another attempt. Your temporary binaries, sockets, profiles and entry belong exclusively to this invocation.

Use the operator's regular account and the working register given below. Inspect existing registrations and destinations first. Keep Witch out of that register. Use absolute installed binaries, never this session's extracted suite, for persistent work. Keep credentials out of profiles, reports and tool output. A request to explain setup is read-only.

Fresh local default, once requested:
1. Use the existing authenticated account and Auth directory below. Default the tool working directory to the operator's home unless they choose another directory. Use the installed commands:
   mrc-cli --registry-path REGISTER init-config --auth-directory AUTH_DIR --enable-error-retention
   mrc-wizard --registry-path REGISTER --init-config --auth-directory AUTH_DIR
   mrc-cli --registry-path REGISTER environments
   Read ENTRY from the ordinary registration. Wizard registration defers Wizard startup.
2. Run the installed mrc-setup ordinary-default --environment-config ENTRY --account ID --workdir DIR --create
   This is the standard fresh configuration. It creates editable default-custom, the full tool selection, State history, automatic Artifact capture and retrieval, Gate configuration, Error bindings and a recorded /main Goal with its working path. The JSON receipt gives the actual paths, scope, tool count and service argv. Without --create it previews the configuration only. No source checkout, handwritten profiles or component protocol scripts are needed.
3. Use the operator's service manager to persist the four returned service commands as this user. Use each argv exactly, with correct quoting. Include the installed bin directory in PATH, set MRC_ENTRY_PATH to ENTRY, and clear inherited MRC_ERROR_SOCKET, MRC_ERROR_UPSTREAM and MRC_EMERGENCY_STATE_HOME. Start Error first, then the observed Host, Broker and Gate. Verify they answer and check Error retrieval by report ID before claiming it works.
4. Verify the saved configuration with mrc-setup check-runtime RUNTIME_FILE --account ID --environment-config ENTRY and the actual ordinary path with mrc-cli --environment-config ENTRY ask /main -- 'Reply OK.'. Check the reply and working directory. Report the selected register, runtime, account ID, Goal, services and actual verification result. Distinguish Wizard registration from a tested Wizard interaction.

Existing, custom or failed setup: preserve personal profiles, service choices, Goals, stores and registrations. Inspect before retrying a partial creation. Never delete existing data to make a fresh command succeed. For custom work, use the read-only preview as a reference and apply only agreed changes through the owners. For a standard setup preserve the built-in default's complete tool selection. Operator-terminal is additive and returns status, not stdout; it cannot substitute for file/exec tools. Keep history and Artifact capture enabled. Resolve discovery failures at their source or report the blocker. Do not silently drop capabilities, broaden restricted tools or patch executables.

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

    let target_registry = env::var_os("MRC_REGISTRY_PATH").or_else(||
        mrc_entry_config::collection::path().ok().map(PathBuf::into_os_string));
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
