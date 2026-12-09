use anyhow::{anyhow, bail, ensure, Context, Result};
use clap::Parser;
use crate::{invoke, load, write};
use serde_json::{json, Value};
use std::{
    env,
    fs::{self, File},
    io::{self, IsTerminal, Write},
    os::unix::{ffi::OsStrExt, io::AsRawFd, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};
#[path = "bindings.rs"]
mod bindings;
#[path = "install.rs"]
mod install;
#[path = "ordinary.rs"]
mod ordinary;
#[path = "runtime.rs"]
mod runtime;
#[path = "services.rs"]
mod services;

#[path = "setup.rs"]
mod setup;
#[path = "witch.rs"]
mod witch;
pub use witch::witch_main;
use install::{flock, lock, Bundle};

#[derive(Parser, Default)]
#[command(name="mrc-wizard", about="Open the Wizard working environment.")]
struct Args {
    /// Initialize or verify this Wizard environment using the shared installation.
    #[arg(long, group="action")] install: bool,
    /// Create the entry and register this launcher; defer account setup until first launch.
    #[arg(long, group="action")] init_config: bool,
    /// Reuse an existing Auth directory on first initialization.
    #[arg(long, requires="init_config")] auth_directory: Option<PathBuf>,
    #[arg(long, group="action")] ps: bool,
    #[arg(long, group="action")] stop: bool,
    #[arg(long, alias="goal")] goal_id: Option<String>,
    #[arg(long)] investigation_context: Option<PathBuf>,
    #[arg(long)] tools_config: Option<PathBuf>,
    #[arg(long)] ordinary_config_path: Option<PathBuf>,
    #[arg(long,visible_alias="environment-register")] registry_path: Option<PathBuf>,
    #[arg(long="environment-config",alias="config-path")] config_path: Option<PathBuf>,
    #[arg(long)] diagnostics: bool,
}

fn styled(text: &str, color: &str) -> String {
    if io::stdout().is_terminal()
        && env::var_os("NO_COLOR").is_none()
        && env::var("TERM").as_deref() != Ok("dumb")
    {
        format!("\x1b[{color}m{text}\x1b[0m")
    } else {
        text.into()
    }
}
fn line(label: &str, text: &str, color: &str) {
    println!("{}{text}", styled(&format!("{label:<10}"), color))
}
fn prompt(text: &str) -> Result<String> {
    print!("{}", styled(text, "33"));
    io::stdout().flush()?;
    let mut response = String::new();
    ensure!(io::stdin().read_line(&mut response)? > 0, "End of input");
    Ok(response.trim().to_ascii_lowercase())
}
fn confirm(q: &str, default: bool) -> Result<bool> {
    let full = format!("{q} {} ", if default { "[Y/n]" } else { "[y/N]" });
    loop {
        match prompt(&full)?.as_str() {
            "" => return Ok(default),
            "yes" | "y" => return Ok(true),
            "no" | "n" => return Ok(false),
            _ => println!("Enter y or n."),
        }
    }
}
fn present(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}
fn base(key: &str, fallback: PathBuf) -> Result<PathBuf> {
    let path = env::var_os(key)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or(fallback);
    ensure!(path.is_absolute(), "{key} must be absolute");
    Ok(path.join("mrc-wizard"))
}
fn resolved(path: &Path) -> Result<PathBuf> {
    match path.symlink_metadata() {
        Ok(_) => return Ok(path.canonicalize()?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(resolved(path.parent().context("expected absolute path")?)?
        .join(path.file_name().context("invalid path")?))
}
fn quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"/_-.".contains(&c))
    {
        return s.into_owned();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}
fn command_name(exe: &Path) -> String {
    if env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .any(|d| d.join("mrc-wizard").canonicalize().ok().as_deref() == Some(exe))
    {
        return "mrc-wizard".into();
    }
    if exe.parent() == env::current_dir().ok().as_deref() {
        quote(&Path::new(".").join(exe.file_name().unwrap()))
    } else {
        quote(exe)
    }
}
enum OrdinaryBinding {
    Selected(PathBuf),
    NoCollection,
    NoOrdinary,
}

fn ordinary_binding(explicit: Option<&Path>) -> Result<OrdinaryBinding> {
    use mrc_entry_config::collection::{self, Collection};
    if let Some(path) = explicit {
        return Ok(OrdinaryBinding::Selected(mrc_entry_config::resolve_entry_path(path)?));
    }
    let path = collection::path()?;
    let Some(entries) = Collection::read(&path).with_context(|| format!("Cannot read {}", path.display()))? else {
        return Ok(OrdinaryBinding::NoCollection);
    };
    Ok(match entries.runtimes.get("ordinary") {
        Some(dest) => OrdinaryBinding::Selected(dest.entry.clone()),
        None => OrdinaryBinding::NoOrdinary,
    })
}

// Inspection uses the conventional entry only for pre-collection installations.
fn ordinary_entry(explicit: Option<&Path>) -> Result<Option<PathBuf>> {
    match ordinary_binding(explicit)? {
        OrdinaryBinding::Selected(path) => Ok(Some(path)),
        OrdinaryBinding::NoCollection => Ok(None),
        OrdinaryBinding::NoOrdinary => Ok(None),
    }
}

fn main_run() -> Result<()> {
    let mut args = Args::parse();
    if let Some(path)=&args.registry_path {ensure!(path.is_absolute(),"Registry path must be absolute");env::set_var("MRC_REGISTRY_PATH",path);}
    let registry=mrc_entry_config::collection::path()?;
    unsafe {
        libc::umask(0o077);
    }
    let exe = env::current_exe()?;
    // The caller owns this temporary file only until its foreground child exits.
    let source_handoff = env::var_os("MRC_SOURCE_HANDOFF").map(PathBuf::from);
    env::remove_var("MRC_SOURCE_HANDOFF");

    let home = PathBuf::from(env::var_os("HOME").context("HOME is unset")?);
    for k in ["MRC_ERROR_SOCKET", "MRC_ERROR_UPSTREAM"] {
        env::remove_var(k)
    }
    let data = base("XDG_DATA_HOME", home.join(".local/share"))?;
    let direct=args.config_path.clone().or_else(||env::var_os("MRC_ENTRY_PATH").map(PathBuf::from));
    let initializing = args.init_config || args.install;
    let entries = if direct.is_none() || initializing {
        mrc_entry_config::collection::Collection::read(&registry)?
    } else { None };
    let registered = entries.as_ref().and_then(|c| c.runtimes.get("wizard"));
    let entry_path = match (direct, registered) {
        (Some(path), _) => mrc_entry_config::resolve_entry_path(&path)?,
        (_, Some(dest)) => dest.entry.clone(),
        _ if initializing => registry.parent().context("registry parent")?.join("environments/wizard/config.yaml"),
        _ => bail!("Wizard is unregistered. Run mrc-witch to set up or repair it."),
    };
    let bin = exe.parent().context("Wizard executable directory")?;
    if initializing {
        let registration = mrc_entry_config::collection::Collection::prepare_registration(
            &registry, "wizard", mrc_entry_config::collection::Destination {
                entry: entry_path.clone(), launcher: exe.clone(),
            }, true)?;
        mrc_entry_config::Entry::initialize_selected(&entry_path, true, args.auth_directory.as_deref(), false)?;
        registration.publish()?;
        if args.init_config { return Ok(()); }
        return setup::commission(bin, &mrc_entry_config::Entry::load(&entry_path)?, &command_name(&exe));
    }
    let entry = mrc_entry_config::Entry::load(&entry_path)
        .with_context(|| format!("Cannot open {}. Run mrc-witch for repair.", entry_path.display()))?;
    let state = entry.resource_path("wizard.state_dir")?;
    if args.ps || args.stop {
        return services::manage(&data, &entry.paths.config, &state, &state, args.stop, args.ordinary_config_path.as_deref(), &entry);
    }
    ensure!(env::var("MRC_WIZARD_ATTACHED").as_deref() != Ok("1"), "Already in Wizard.");
    env::set_var("MRC_EMERGENCY_STATE_HOME", &state);
    fs::create_dir_all(&data)?;
    let lease = File::options().append(true).create(true).open(data.join("runtime.lock"))?;
    let _installer = lock(&data.join("install.lock"))?;
    let _startup = lock(&state.join("startup.lock"))?;
    flock(&lease, libc::LOCK_SH)?;
    let context = if let Some(file) = &args.investigation_context {
        load(file)?
    } else if let Some(file) = source_handoff.filter(|_| args.goal_id.is_none() && args.ordinary_config_path.is_none()) {
        let info = load(&file)?;
        ensure!(info["version"] == 1, "Unsupported source handoff");
        ensure!(info["entry_path"].as_str().is_some_and(|p| Path::new(p).is_absolute()),
            "Missing or invalid source entry in handoff");
        args.goal_id = info["goal"]["id"].as_str().map(str::to_owned);
        if args.tools_config.is_none() {
            args.tools_config = info["tools_config"].as_str().map(PathBuf::from);
        }
        info
    } else {
        json!({})
    };
    ensure!(context.is_object(), "Invalid investigation context");
    let supplied = context["entry_path"].as_str().map(Path::new);
    if let Some(source) = supplied {
        ensure!(source.is_absolute(), "Expected an absolute source entry in the investigation context");
        if let Some(explicit) = &args.ordinary_config_path {
            ensure!(std::path::absolute(explicit)? == source, "Source entry differs from investigation context");
        }
    }
    let ordinary = ordinary_entry(args.ordinary_config_path.as_deref().or(supplied))
        .and_then(|path| path.context("No ordinary runtime is registered."));
    let ordinary = match ordinary {
        Ok(path) => Some(path),
        Err(e) => {
            let command = command_name(&exe);
            let hint = format!("To select a source explicitly:\n    {command} --ordinary-config-path /path/to/config.yaml");
            ensure!(args.goal_id.is_none() && context["goal"].as_object().is_none_or(|g| g.is_empty()),
                "Cannot select the source for this Goal: {e:#}\n{hint}");
            eprintln!("Ordinary target unavailable: {e:#}\nOpening global Wizard. {hint}");
            None
        }
    };
    let mut cli = runtime::attach(bin, &entry_path, &entry, ordinary.as_deref(),
        context, None, &args, &lease)?;
    io::stdout().flush()?;
    // Close-on-exec on startup locks releases them atomically on successful handoff.
    cli.env("MRC_CLIENT_LEASE_FD",lease.as_raw_fd().to_string());
    runtime::inherit_on_exec(&mut cli, lease.as_raw_fd(), false);
    Err(cli.exec().into())
}
extern "C" fn interrupted(_: i32) {
    unsafe {
        let msg = b"\nInterrupted.\n";
        libc::write(2, msg.as_ptr().cast(), msg.len());
        libc::_exit(130)
    }
}
pub fn wizard_main() {
    unsafe {
        libc::signal(libc::SIGINT, interrupted as *const () as libc::sighandler_t);
    }
    if let Err(e) = main_run() {
        if e.is::<setup::SignInDeferred>() { return; }
        let message = format!("{e:#}");
        let command=env::current_exe().ok().map(|p|command_name(&p)).unwrap_or_else(||"mrc-wizard".to_owned());
        let color=io::stderr().is_terminal() && env::var_os("NO_COLOR").is_none() && env::var("TERM").as_deref()!=Ok("dumb");
        let message=message.lines().map(|line|{
            let Some(cmd)=line.strip_prefix("    ") else{return line.to_owned();};
            let actual=cmd.strip_prefix("mrc-wizard ").map(|args|format!("{command} {args}")).unwrap_or_else(||cmd.into());
            if color {format!("    \x1b[36m{actual}\x1b[0m")}else{format!("    {actual}")}
        }).collect::<Vec<_>>().join("\n");
        eprintln!("Failed    {message}");
        std::process::exit(1)
    }
}
