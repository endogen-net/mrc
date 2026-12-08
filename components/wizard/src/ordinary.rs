use super::{line, ordinary_binding, resolved, Bundle, OrdinaryBinding};
use anyhow::{ensure, Context, Result};
use mrc_entry_config::{collection::{self, Collection, Destination}, Entry};
use crate::entries;
use std::{env, fs, io, os::unix::fs::PermissionsExt, path::{Path, PathBuf}, process::Command};

use super::witch::InstallArgs;

const SYSTEM_BIN: &str = "/usr/local/bin";

/// Verify the bundle in a private directory before touching an installed executable.
fn stage(exe: &Path, directory: &Path) -> Result<PathBuf> {
    Bundle::open(exe)?.extract(directory)?;
    Ok(directory.join("bin"))
}

fn stage_local(exe: &Path, dst: &Path) -> Result<tempfile::TempDir> {
    fs::create_dir_all(dst)?;
    let tmp = tempfile::tempdir_in(dst)?;
    stage(exe, tmp.path())?;
    Ok(tmp)
}

fn install_local(files: &[PathBuf], dst: &Path) -> Result<()> {
    for path in files {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        fs::rename(path, dst.join(path.file_name().context("Missing binary name")?))?;
    }
    Ok(())
}

fn stage_system(exe: &Path) -> Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    let bin = stage(exe, tmp.path())?;
    for name in ["mrcd", "mrc-cli", "mrc-broker", "mrc-gateway", "mrc-wizard"] {
        ensure!(bin.join(name).is_file(), "Missing staged executable: {name}");
    }
    Ok(tmp)
}

fn system_copy(files: &[PathBuf]) -> Result<()> {
    let status = Command::new("install")
        .args(["-D", "-o", "root", "-g", "root", "-m", "0755", "-t", SYSTEM_BIN, "--"])
        .args(files)
        .status()
        .context("Could not start the system install command")?;
    ensure!(status.success(), "System install command failed ({status})");
    Ok(())
}

fn retained_files(path: &Path, dst: &Path, allow_new: bool) -> Result<Vec<PathBuf>> {
    let entry = match Entry::load(path) {
        Ok(entry) => entry,
        Err(e) if allow_new && e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => Entry::defaults(false)?,
        Err(e) if !allow_new && e.kind() == io::ErrorKind::NotFound =>
            return Err(e).context("Cannot check retained paths. Restore the selected entry or pass --ordinary-config-path FILE for an existing entry."),
        Err(e) => return Err(e).context("Preserved ordinary configuration. Add or repair its paths mapping before installing."),
    };
    protected_paths(path,dst,&entry)
}

fn protected_paths(path:&Path,dst:&Path,entry:&Entry)->Result<Vec<PathBuf>> {
    let destination = resolved(&std::path::absolute(dst)?)?;
    let mut files = Vec::new();
    for protected in [&entry.paths.config, &entry.paths.runtime_profile_dir, &entry.paths.tool_profile_dir].into_iter().chain(entry.resource_paths()?.iter()) {
        let actual=resolved(protected)?;
        ensure!(!destination.starts_with(&actual),
            "Binary directory overlaps retained files at {}", protected.display());
        files.push(actual);
        files.push(protected.to_owned());
    }
    let registry=collection::path()?;
    for file in [path,registry.as_path()].into_iter().chain(entry.paths.cli_preferences.as_deref()) {
        let retained = resolved(file).with_context(|| format!("Cannot resolve retained file {}", file.display()))?;
        ensure!(!destination.starts_with(&retained), "Binary directory overlaps retained file {}", file.display());
        files.push(retained);
        files.push(file.to_owned());
    }
    Ok(files)
}

fn check_binary_destinations(dst: &Path, files: &[PathBuf], retained: Option<&[PathBuf]>) -> Result<()> {
    let directory = resolved(&std::path::absolute(dst)?)?;
    for file in files {
        let target = directory.join(file.file_name().context("Missing binary name")?);
        match fs::metadata(&target) {
            Ok(metadata) => {
                ensure!(!metadata.is_dir(), "Binary destination is a directory: {}", target.display());
                ensure!(metadata.is_file(), "Binary destination is not a regular file: {}",target.display());
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e).with_context(|| format!("Cannot inspect binary destination {}", target.display())),
        }
        ensure!(!target.is_symlink(), "Refusing binary symlink: {}",target.display());
        if let Some(retained) = retained {
            let actual = resolved(&target).with_context(|| format!("Cannot resolve binary destination {}", target.display()))?;
            for protected in retained {
                ensure!(!actual.starts_with(protected) && !protected.starts_with(&actual)
                    && !target.starts_with(protected) && !protected.starts_with(&target),
                    "Binary destination {} overlaps retained file {}", target.display(), protected.display());
            }
        }
    }
    Ok(())
}

pub(super) fn install(exe: &Path, args: &InstallArgs) -> Result<()> {
    let as_root = unsafe { libc::geteuid() } == 0;
    ensure!(!args.system_wide || as_root, "System installation needs an operator-run install. From the built source tree run sudo make install PREFIX=/usr/local.");
    let dst = if args.system_wide { PathBuf::from(SYSTEM_BIN) }
        else if let Some(path) = &args.bindir { path.clone() }
        else { PathBuf::from(env::var_os("HOME").context("HOME is unset")?).join(".local/bin") };

    // System staging has no dependency on an entry, a collection or a running service.
    let staging = args.system_wide.then(|| stage_system(exe)).transpose()?;
    let mut registration = None;
    let standalone_repair=args.binaries_only && args.bindir.is_none() && args.ordinary_config_path.is_none();
    let retained = if args.system_wide {
        // Root system publication remains registry-free unless a specific entry
        // was supplied for protection. Never register a personal root entry.
        args.ordinary_config_path.as_deref().map(|path| {
            let path=mrc_entry_config::resolve_entry_path(path)?;
            retained_files(&path,&dst,false)
        }).transpose()?
    } else if standalone_repair {
        // Explicit binary-only recovery of the conventional destination. If a usable
        // entry exists, still enforce its resource protections. Do not alter registry/config.
        let registry=collection::path()?;
        let path=match ordinary_binding(None) {
            Ok(OrdinaryBinding::Selected(path))=>path,
            Ok(_)=>registry.parent().context("registry parent")?.join("environments/ordinary/config.yaml"),
            Err(error)=>{eprintln!("Registry unavailable: {error:#}");registry.parent().context("registry parent")?.join("environments/ordinary/config.yaml")},
        };
        match Entry::load(&path) {
            Ok(entry)=>Some(protected_paths(&path,&dst,&entry)?),
            Err(error)=>{
                eprintln!("Binary-only repair without a readable selected entry at {}: {error}. Only bundled binaries will be replaced; registry and entry are not migrated.",path.display());
                // Even without an entry, protect the known registry and conventional entry paths.
                let mut protected=Vec::new();
                for file in [&registry,&path] {protected.push(file.clone());protected.push(resolved(file)?);}
                Some(protected)
            },
        }
    } else {
        let (path, allow_new) = match ordinary_binding(args.ordinary_config_path.as_deref())? {
            OrdinaryBinding::Selected(path) => (path, !args.binaries_only),
            OrdinaryBinding::NoCollection | OrdinaryBinding::NoOrdinary => {
                ensure!(!mrc_entry_config::location("mrc")?.symlink_metadata().is_ok(),"Legacy ordinary configuration exists; explicitly migrate before installing");
                (collection::path()?.parent().context("registry parent")?.join("environments/ordinary/config.yaml"),true)
            },
        };
        let retained = retained_files(&path, &dst, allow_new)?;
        if !args.binaries_only {
            let pending = Collection::prepare_registration(&collection::path()?, "ordinary",
                Destination { entry: path.clone(), launcher: std::path::absolute(dst.join("mrc-cli"))? }, true)?;
            registration = Some((path, pending));
        }
        Some(retained)
    };
    let stage = match staging {
        Some(stage) => stage,
        None => stage_local(exe, &dst)?,
    };
    let files = entries(&stage.path().join("bin"))?;
    check_binary_destinations(&dst, &files, retained.as_deref())?;
    if let Some((path, _)) = &registration {
        Entry::initialize(path, false)
            .with_context(|| format!("Could not initialize ordinary entry {}", path.display()))?;
    }

    if args.system_wide {
        system_copy(&files)?;
    } else {
        install_local(&files, &dst)?;
    }
    if let Some((path, registration)) = registration {
        registration.publish()?;
        line("Entry", &path.display().to_string(), "36");
    }
    println!("Installed MRC executables in {}", dst.display());
    if args.system_wide { println!("Running services use them on their next restart."); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_profile_ancestor_and_binary_symlink_are_rejected() {
        let dst=tempfile::tempdir().unwrap();
        let target=dst.path().canonicalize().unwrap().join("mrc-cli");
        let protected=target.join("profiles");
        assert!(check_binary_destinations(dst.path(), &[PathBuf::from("mrc-cli")], Some(&[protected])).is_err());
        let sentinel=dst.path().join("retained");fs::write(&sentinel,b"keep").unwrap();
        std::os::unix::fs::symlink(&sentinel,&target).unwrap();
        assert!(check_binary_destinations(dst.path(), &[PathBuf::from("mrc-cli")], None).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(),b"keep");
    }

    #[test]
    fn directory_check_runs_without_a_personal_entry() {
        let dst = tempfile::tempdir().unwrap();
        let dir = dst.path().join("directory");
        fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&dir, dst.path().join("linked-directory")).unwrap();

        for name in ["directory", "linked-directory"] {
            let error = check_binary_destinations(dst.path(), &[PathBuf::from(name)], None).unwrap_err();
            let target = dst.path().canonicalize().unwrap().join(name);
            assert_eq!(error.to_string(), format!("Binary destination is a directory: {}", target.display()));
        }
    }
}
