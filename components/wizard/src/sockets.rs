//! Short socket spellings without relocating Host ordering or Broker definitions.
use super::*;
use sha2::{Digest, Sha256};
use std::os::unix::{
    fs::{symlink, DirBuilderExt, MetadataExt},
    net::SocketAddr,
};

pub struct Paths {
    pub directory: PathBuf,
    pub broker_data: PathBuf,
}

impl Paths {
    pub fn host(&self) -> PathBuf {
        self.directory.join("s/host.sock")
    }
    pub fn broker(&self) -> PathBuf {
        self.directory.join("b/broker")
    }
    pub fn gate(&self) -> PathBuf {
        self.directory.join("gate.sock")
    }

    fn validate(&self) -> Result<()> {
        // CLI receiver_scope is cli.<128-bit hex>, plus the longest suffix.
        // Check the complete generated pathname, not just control.sock.
        for path in [
            self.host(),
            self.gate(),
            self.broker().join("control.sock"),
            self.broker()
                .join(format!("out-cli.{}.consolidations.sock", "0".repeat(32))),
        ] {
            SocketAddr::from_pathname(&path).with_context(|| {
                format!(
                    "Wizard socket path is too long ({} bytes): {}",
                    path.as_os_str().as_bytes().len(),
                    path.display()
                )
            })?;
        }
        Ok(())
    }
}

fn name(data: &Path, state: &Path) -> String {
    let mut hash = Sha256::new();
    hash.update(data.as_os_str().as_bytes());
    hash.update([0]);
    hash.update(state.as_os_str().as_bytes());
    format!("mw{}", &format!("{:x}", hash.finalize())[..20])
}

fn private(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_dir()
            && !m.file_type().is_symlink()
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0,
        "Not an owner-only Wizard runtime directory: {}",
        path.display()
    );
    Ok(())
}

fn create_private(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    private(path)
}

fn alias(path: &Path, target: &Path) -> Result<()> {
    match fs::read_link(path) {
        Ok(actual) => ensure!(
            actual == target,
            "Unexpected Wizard socket alias: {}",
            path.display()
        ),
        Err(e) if e.kind() == io::ErrorKind::NotFound => symlink(target, path)?,
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub fn saved(data: &Path, state: &Path) -> Result<Option<Paths>> {
    let path = state.join("socket-paths.json");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(m) => ensure!(
            m.is_file()
                && !m.file_type().is_symlink()
                && m.uid() == unsafe { libc::geteuid() }
                && m.mode() & 0o077 == 0,
            "Untrusted Wizard socket path record: {}",
            path.display()
        ),
    }
    let value = load(&path)?;
    let directory = PathBuf::from(
        value["directory"]
            .as_str()
            .context("Missing socket directory")?,
    );
    let broker_data = PathBuf::from(
        value["broker_data"]
            .as_str()
            .context("Missing Broker directory")?,
    );
    ensure!(
        directory.is_absolute()
            && directory.file_name() == Some(name(data, state).as_ref())
            && broker_data.is_absolute()
            && broker_data.file_name() == Some(std::ffi::OsStr::new("broker")),
        "Invalid Wizard socket path record: {}",
        path.display()
    );
    let paths = Paths {
        directory,
        broker_data,
    };
    paths.validate()?;
    match paths.directory.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some(paths)),
        Err(e) => return Err(e.into()),
        Ok(_) => (),
    }
    {
        private(&paths.directory)?;
        for (link, target) in [
            (paths.directory.join("s"), state),
            (
                paths.directory.join("b"),
                paths.broker_data.parent().unwrap(),
            ),
        ] {
            match fs::read_link(&link) {
                Ok(actual) => ensure!(
                    actual == target,
                    "Unexpected Wizard socket alias: {}",
                    link.display()
                ),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(Some(paths))
}

pub fn prepare(data: &Path, state: &Path, legacy: &Path) -> Result<Paths> {
    let paths = if let Some(paths) = saved(data, state)? {
        paths
    } else {
        // Do not launch a second layout alongside an older runtime.
        for (service, path) in [
            ("host", state.join("host.sock")),
            ("broker", legacy.join("broker/control.sock")),
            ("gate", legacy.join("gate.sock")),
        ] {
            match path.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
                Ok(_) => (),
            }
            ensure!(!runtime::probe(&path, service)?,
                "Older private Wizard services are running. Stop them first:\n    mrc-wizard --stop\n");
        }
        let fallback = Path::new("/tmp").join(name(data, state));
        let mut directory = fallback.clone();
        if let Some(parent) = env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            let candidate = parent.join(name(data, state));
            let trial = Paths {
                directory: candidate.clone(),
                broker_data: state.join("broker"),
            };
            if parent.is_absolute() && private(&parent).is_ok() && trial.validate().is_ok() {
                directory = candidate;
            }
        }
        // Existing Broker definitions remain in place. Fresh installations use
        // persistent State storage, never /tmp for targets.json.
        let broker_data = if legacy.join("broker").is_dir() {
            legacy.join("broker")
        } else {
            state.join("broker")
        };
        Paths {
            directory,
            broker_data,
        }
    };
    paths.validate()?;
    create_private(&paths.directory)?;
    fs::create_dir_all(state)?;
    fs::create_dir_all(&paths.broker_data)?;
    alias(&paths.directory.join("s"), state)?;
    alias(
        &paths.directory.join("b"),
        paths.broker_data.parent().unwrap(),
    )?;
    write(
        &state.join("socket-paths.json"),
        &serde_json::to_vec_pretty(&json!({
            "directory":paths.directory, "broker_data":paths.broker_data
        }))?,
    )?;
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn validates_full_generated_receiver_path() {
        let short = Paths {
            directory: PathBuf::from("/run/user/1000/mw01234567890123456789"),
            broker_data: "/unused".into(),
        };
        short.validate().unwrap();
        let long = Paths {
            directory: PathBuf::from(format!("/tmp/{}", "x".repeat(60))),
            broker_data: "/unused".into(),
        };
        assert!(long
            .validate()
            .unwrap_err()
            .to_string()
            .contains("consolidations.sock"));
    }

    #[test]
    fn aliases_preserve_state_and_reject_replacement() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("saved");
        fs::create_dir(&state).unwrap();
        fs::write(state.join("host.units.json"), b"retained").unwrap();
        let runtime = root.path().join("runtime");
        create_private(&runtime).unwrap();
        alias(&runtime.join("s"), &state).unwrap();
        assert_eq!(
            fs::read(runtime.join("s/host.units.json")).unwrap(),
            b"retained"
        );
        assert!(alias(&runtime.join("s"), root.path()).is_err());
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private(&runtime).is_err());
    }
}
