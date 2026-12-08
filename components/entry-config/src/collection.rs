//! Named entry points. Each entry configuration remains authoritative for its resources.
use super::{absolute, bounded_read, invalid, location};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    #[serde(rename="config")]
    pub entry: PathBuf,
    pub launcher: PathBuf,
}
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Collection {
    pub default: Option<String>,
    #[serde(rename="environments")]
    pub runtimes: BTreeMap<String, Destination>,
}
/// Holds the collection lock and a fully checked prospective edit until publication.
pub struct Registration {
    directory: fs::File,
    replacement: Option<(tempfile::NamedTempFile, PathBuf)>,
}

impl Registration {
    pub fn publish(self) -> io::Result<()> {
        if let Some((file, path)) = self.replacement {
            file.persist(path)?;
            self.directory.sync_all()?;
        }
        Ok(())
    }
}

pub fn path() -> io::Result<PathBuf> {
    let path=match std::env::var_os("MRC_REGISTRY_PATH") {Some(value)=>PathBuf::from(value),None=>location("mrc")?.with_file_name("environments.yaml")};
    absolute(&path)?;Ok(path)
}
pub fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
impl Collection {
    pub fn read(path: &Path) -> io::Result<Option<Self>> {
        let data = match bounded_read(path, 65536) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => return Ok(None),
            other => other?,
        };
        let value: Self = serde_yaml::from_slice(&data)
            .map_err(|e| invalid(format!("{}: {e}", path.display())))?;
        for (name, dest) in &value.runtimes {
            if !valid(name) {
                return Err(invalid(format!("Invalid runtime name {name}")));
            }
            absolute(&dest.entry)?;
            absolute(&dest.launcher)?;
        }
        value.get(value.default.as_deref().ok_or_else(||invalid(format!("{}: registry requires a default environment",path.display())))?)?;
        Ok(Some(value))
    }
    pub fn get(&self, name: &str) -> io::Result<&Destination> {
        self.runtimes
            .get(name)
            .ok_or_else(|| invalid(format!("No registered runtime named {name}")))
    }
    pub fn register(
        path: &Path,
        name: &str,
        dest: Destination,
        select_default: bool,
    ) -> io::Result<()> {
        Self::prepare_registration(path, name, dest, select_default)?.publish()
    }

    pub fn prepare_registration(
        path: &Path,
        name: &str,
        dest: Destination,
        _select_default: bool,
    ) -> io::Result<Registration> {
        if !valid(name) {
            return Err(invalid("invalid runtime name"));
        }
        absolute(&dest.entry)?;
        absolute(&dest.launcher)?;
        let target = if path.is_symlink() {
            Some(fs::canonicalize(path)?)
        } else {
            None
        };
        let path = target.as_deref().unwrap_or(path);
        let parent = path.parent().ok_or_else(|| invalid("missing parent"))?;
        fs::create_dir_all(parent)?;
        let guard = fs::File::open(parent)?;
        guard.lock()?;
        let mut collection = Self::read(path)?.unwrap_or_default();
        if let Some(existing) = collection.runtimes.get(name) {
            if existing.entry != dest.entry {
                return Err(invalid(format!(
                    "Runtime {name} already has a different binding in {}",
                    path.display()
                )));
            }
            if collection.default.is_some() {
                return Ok(Registration { directory: guard, replacement: None });
            }
        }
        collection.runtimes.entry(name.to_owned()).or_insert(dest);
        if collection.default.is_none() {
            collection.default = Some(name.into());
        }
        let yaml = serde_yaml::to_string(&collection).map_err(|e| invalid(e.to_string()))?;
        if yaml.len() > 65536 {
            return Err(invalid("collection exceeds 64 KiB"));
        }
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(yaml.as_bytes())?;
        file.as_file().sync_all()?;
        Ok(Registration {
            directory: guard,
            replacement: Some((file, path.to_owned())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dest(name: &str) -> Destination {
        Destination {
            entry: format!("/config/{name}.yaml").into(),
            launcher: format!("/bin/{name}").into(),
        }
    }
    #[test]
    fn staged_registration_only_publishes_after_success() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtimes.yaml");
        Collection::register(&path, "wizard", dest("wizard"), false).unwrap();
        let before = fs::read(&path).unwrap();
        let prepare = || Collection::prepare_registration(&path, "ordinary", dest("ordinary"), true).unwrap();
        let pending = prepare();
        assert_eq!(fs::read(&path).unwrap(), before);
        drop(pending);
        assert_eq!(fs::read(&path).unwrap(), before);
        prepare().publish().unwrap();
        let published = Collection::read(&path).unwrap().unwrap();
        assert_eq!(published.default.as_deref(), Some("wizard"));
        assert_eq!(published.runtimes["ordinary"].entry, dest("ordinary").entry);
    }

    #[test]
    fn independent_bootstrap_and_repeat_registration_preserve_user_choices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtimes.yaml");
        Collection::register(&path, "wizard", dest("wizard"), false).unwrap();
        assert_eq!(Collection::read(&path).unwrap().unwrap().default.as_deref(),Some("wizard"));
        Collection::register(&path, "ordinary", dest("ordinary"), true).unwrap();
        let mut entries = Collection::read(&path).unwrap().unwrap();
        entries.default = Some("wizard".into());
        let source = serde_yaml::to_string(&entries).unwrap() + "# personal choice\n";
        fs::write(&path, &source).unwrap();
        Collection::register(&path, "ordinary", dest("ordinary"), true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        assert!(Collection::register(&path, "ordinary", dest("other"), true).is_err());
        fs::write(&path, "default: missing\nenvironments: {}\n").unwrap();
        assert!(Collection::read(&path).is_err());
    }
}
