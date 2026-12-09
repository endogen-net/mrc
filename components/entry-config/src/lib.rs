//! Human entry points select locations once. Component invocations carry concrete resources.
pub mod collection;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{self, Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Paths {
    pub config: PathBuf,
    pub runtime_profile_dir: PathBuf,
    pub tool_profile_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_preferences: Option<PathBuf>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Entry {
    pub paths: Paths,
    #[serde(default)]
    pub resources: serde_json::Map<String, serde_json::Value>,
    /// Stable original entry pathname used only for persisted source identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_identity: Option<PathBuf>,
    // Ordinary installations may keep their existing CLI preferences inline.
    #[serde(flatten)]
    pub preferences: serde_yaml::Mapping,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn bounded_read(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid(format!(
            "{}: configuration exceeds {limit} bytes",
            path.display()
        )));
    }
    Ok(bytes)
}

fn absolute(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || path.as_os_str().as_encoded_bytes().contains(&0)
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(invalid(format!(
            "expected an absolute path without '..': {}",
            path.display()
        )));
    }
    Ok(())
}

pub fn xdg(key: &str, suffix: &str) -> io::Result<PathBuf> {
    let base = match env::var_os(key).filter(|v| !v.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => {
            PathBuf::from(env::var_os("HOME").ok_or_else(|| invalid("HOME is unset"))?).join(suffix)
        }
    };
    absolute(&base)?;
    Ok(base)
}

pub fn location(application: &str) -> io::Result<PathBuf> {
    Ok(xdg("XDG_CONFIG_HOME", ".config")?
        .join(application)
        .join("config.yaml"))
}

impl Entry {
    pub fn defaults(wizard: bool) -> io::Result<Self> {
        let name = if wizard { "wizard" } else { "ordinary" };
        let config = collection::path()?.parent().ok_or_else(||invalid("registry parent"))?
            .join("environments").join(name);
        let app = if wizard {"mrc-wizard"} else {"mrc"};
        let state = xdg("XDG_STATE_HOME", ".local/state")?.join(app);
        let data = xdg("XDG_DATA_HOME", ".local/share")?.join(app);
        Self::at_roots(config, state, data, false)
    }

    /// Construct an entry from roots already selected by its launcher.
    pub fn at_roots(config: PathBuf, state: PathBuf, data: PathBuf, fixed: bool) -> io::Result<Self> {
        for root in [&config, &state, &data] { absolute(root)?; }
        let paths = Paths {runtime_profile_dir:config.join("runtime-profiles"),
            tool_profile_dir:config.join("tool-profiles"), cli_preferences:None,config};
        let resources = serde_json::json!({
            "goal":{"database_path":data.join("goals.sqlite")},
            "state":{"database_path":data.join("state.sqlite")},
            "understanding":{"database_path":data.join("understanding.sqlite")},
            "flow":{"database_path":data.join("flows.sqlite")},
            "artifact":{"store_root":data.join("artifacts")},
            "auth":{"directory":data.join("auth")},
            "cli":{"prompt_history_dir":state.join("prompt-history.goals"),"last_goal_path":state.join("last-goal.json")},
            "host":{"socket_path":state.join("host/control.sock"),"queue_database_path":data.join("queue.sqlite"),"units_path":state.join("host/units.json")},
            "broker":{"socket_path":state.join("broker/control.sock"),"directory":state.join("broker")},
            "gate":{"socket_path":state.join("runtime-gate/control.sock"),"control_socket_path":state.join("runtime-gate/provision.sock")},
            "error":{"socket_path":state.join("error/control.sock"),"directory":data.join("errors")},
            "wizard":{"state_dir":state}
        }).as_object().expect("resource object").clone();
        let mut preferences=serde_yaml::Mapping::new();
        if fixed { preferences.insert(serde_yaml::Value::String("environment_switching".into()),serde_yaml::Value::Bool(false)); }
        Ok(Self {paths,resources,source_identity:None,preferences})
    }

    pub fn resource_path(&self, name:&str) -> io::Result<PathBuf> {
        let mut parts=name.split('.');
        let first=parts.next().ok_or_else(||invalid("empty resource name"))?;
        let mut value=self.resources.get(first);
        for part in parts {value=value.and_then(|v|v.get(part));}
        let path=value.and_then(|v|v.as_str()).ok_or_else(||invalid(format!("resources.{name}: expected an absolute path")))?;
        let path=PathBuf::from(path);absolute(&path)?;Ok(path)
    }
    /// Enumerate explicitly declared concrete paths, without creating or opening them.
    pub fn resource_paths(&self)->io::Result<Vec<PathBuf>> {
        fn collect(value:&serde_json::Value,field:&str,paths:&mut Vec<PathBuf>)->io::Result<()> {
            if let Some(map)=value.as_object(){for (key,value) in map {collect(value,&format!("{field}.{key}"),paths)?;}}
            else if let Some(path)=value.as_str(){let path=PathBuf::from(path);absolute(&path).map_err(|e|invalid(format!("{field}: {e}")))?;paths.push(path);}
            else{return Err(invalid(format!("{field}: expected an absolute concrete path or resource table")));}
            Ok(())
        }
        let mut paths=Vec::new();for (key,value) in &self.resources {collect(value,&format!("resources.{key}"),&mut paths)?;}Ok(paths)
    }
    pub fn auth(&self)->io::Result<PathBuf>{self.resource_path("auth.directory")}
    pub fn installed_goal(&self)->io::Result<PathBuf>{self.resource_path("goal.database_path")}

    pub fn load(path: &Path) -> io::Result<Self> {
        let result = (|| {
            let bytes = bounded_read(path, 65536)?;
            let e: Entry = serde_yaml::from_slice(&bytes).map_err(|e| invalid(e.to_string()))?;
            for p in [&e.paths.config, &e.paths.runtime_profile_dir, &e.paths.tool_profile_dir]
                .into_iter()
                .chain(e.paths.cli_preferences.iter()).chain(e.source_identity.iter())
            {
                absolute(p)?;
            }
            if e.paths.cli_preferences.is_some() && !e.preferences.is_empty() {
                return Err(invalid(
                    "choose either inline preferences or paths.cli_preferences",
                ));
            }
            e.resource_paths()?;
            Ok(e)
        })();
        result.map_err(|err: io::Error| {
            io::Error::new(err.kind(), format!("{}: {err}", path.display()))
        })
    }

    /// Publish a complete entry without replacing an existing file, even during concurrent setup.
    pub fn initialize(path: &Path, wizard: bool) -> io::Result<()> {
        Self::initialize_selected(path, wizard, None, false)
    }

    /// Select resources only when creating an entry. Re-initialization never rewrites it.
    pub fn initialize_selected(path: &Path, wizard: bool, auth: Option<&Path>, retain_errors: bool) -> io::Result<()> {
        if let Some(dir) = auth {
            absolute(dir)?;
            if dir.to_str().is_none() { return Err(invalid("expected UTF-8 Auth directory")); }
        }
        let verify = || -> io::Result<()> {
            let existing = Self::load(path)?;
            if let Some(dir) = auth {
                if existing.auth()? != dir { return Err(invalid("existing Auth directory differs; entry preserved")); }
            }
            if retain_errors && existing.resource_path("cli.error_socket")? != existing.resource_path("error.socket_path")? {
                return Err(invalid("existing CLI Error binding differs; entry preserved"));
            }
            Ok(())
        };
        match fs::symlink_metadata(path) {
            Ok(_) => return verify(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut entry = Self::defaults(wizard)?;
        if let Some(dir) = auth {
            entry.resources["auth"]["directory"] = serde_json::json!(dir);
        }
        if retain_errors {
            entry.resources["cli"]["error_socket"] = serde_json::json!(entry.resource_path("error.socket_path")?);
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        let yaml = serde_yaml::to_string(&entry).map_err(|e| invalid(e.to_string()))?;
        temp.write_all(yaml.as_bytes())?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(path) {
            Ok(_) => fs::File::open(parent)?.sync_all(),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => verify(),
            Err(e) => Err(e.error),
        }
    }
}

/// Human-facing default selection. Structured component calls do not use this.
/// Normalize a human-supplied configuration path consistently before selecting it.
pub fn resolve_entry_path(path:&Path)->io::Result<PathBuf>{
 let path=std::path::absolute(path)?;absolute(&path)?;Ok(path)
}
pub fn selected(name:Option<&str>,direct:Option<&Path>)->io::Result<(PathBuf,Entry)> {
 if name.is_some() && direct.is_some(){return Err(invalid("cannot combine a named environment and direct configuration"));}
 let inherited=if name.is_none() && direct.is_none(){env::var_os("MRC_ENTRY_PATH").map(PathBuf::from)}else{None};
 let path=if let Some(path)=direct.or(inherited.as_deref()){resolve_entry_path(path)?}else{
  let registry=collection::path()?;
  let entries=collection::Collection::read(&registry)?.ok_or_else(||invalid(format!("{}: environment registry is missing; initialize explicitly or migrate legacy configuration",registry.display())))?;
  let name=name.or(entries.default.as_deref()).ok_or_else(||invalid("registry requires a default environment"))?;
  entries.get(name)?.entry.clone()
 };
 let entry=Entry::load(&path)?;Ok((path,entry))
}
pub fn ordinary()->io::Result<Entry>{selected(None,None).map(|(_,entry)|entry)}

#[cfg(test)]
mod tests {
 use super::*;
 #[test] fn generated_resources_exclude_canceled_monitor(){
  let d=tempfile::tempdir().unwrap();
  for fixed in [false,true] {
   let e=Entry::at_roots(d.path().join("config"),d.path().join("state"),d.path().join("data"),fixed).unwrap();
   assert!(!e.resources.contains_key("monitor"));
  }
 }
 #[test] fn concrete_resources_and_no_legacy_paths(){
  let d=tempfile::tempdir().unwrap();let p=d.path().join("environment-config.yaml");
  let yaml=format!("paths:\n  config: {0}\n  runtime_profile_dir: {0}/runtime-profiles\n  tool_profile_dir: {0}/tools\nresources:\n  state:\n    database_path: {0}/existing.sqlite\n",d.path().display());
  fs::write(&p,&yaml).unwrap();let e=Entry::load(&p).unwrap();assert_eq!(e.resource_path("state.database_path").unwrap(),d.path().join("existing.sqlite"));assert!(e.resource_path("auth.directory").is_err());assert!(!d.path().join("existing.sqlite").exists());
  fs::write(&p,yaml+"  bad: relative\n").unwrap();assert!(Entry::load(&p).is_err());
 }
 #[test] fn initialization_rejects_dangling_entry(){let d=tempfile::tempdir().unwrap();let p=d.path().join("entry");std::os::unix::fs::symlink("missing",&p).unwrap();assert!(Entry::initialize(&p,false).is_err());}
}
