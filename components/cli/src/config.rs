//! User data only: no terminal ownership, rendering, or command execution.
pub use presentation_config as presentation;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{
    Deserialize,
    de::{self},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

// Fixed built-in definition; user overrides are loaded separately.
const BUNDLED_KEYBINDINGS: &str = r###"all_modes:
  ctrl+d: /cli detach
  ctrl+c: /cli edit reset
  esc: /cli command_mode
  ctrl+g: /cli goal_choose
  ctrl+w: /cli spawn wizard
  f6: /env
command:
  ctrl+space: /cli goal_previous
  ctrl+@: /cli goal_previous
  r: /cli reasoning_mode
  i: /cli insert_mode
  k: /cli history_previous
  j: /cli history_next
insert:
  ctrl+a: /cli edit home
  ctrl+e: /cli edit end
  ctrl+b: /cli edit left
  ctrl+f: /cli edit right
  ctrl+u: /cli edit clear
  backspace: /cli edit backspace
  delete: /cli edit delete
  left: /cli edit left
  right: /cli edit right
  home: /cli edit home
  end: /cli edit end
  tab: /cli edit complete
"###;

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    /// Optional local archive selected for the CLI-owned Mailbox.
    #[serde(skip)]
    pub error_socket: Option<PathBuf>,
    /// Connection from the CLI host to the executor for the return socket.
    pub terminal_requester_ssh: Option<protocol::interfaces::ssh::Connection>,
    /// Explicit interactive SSH targets offered by this attachment.
    pub terminal_targets: std::collections::BTreeMap<String,protocol::interfaces::ssh::Connection>,
    /// Optional absolute path overrides for CLI-owned retained state.
    #[serde(deserialize_with = "absolute_path")]
    pub prompt_history_path: Option<PathBuf>,
    #[serde(deserialize_with = "absolute_path")]
    pub prompt_history_dir: Option<PathBuf>,
    /// Retired preference: consume without retaining it or opening a database.
    #[serde(rename = "exec_stats_path")]
    _retired_exec_stats_path: Option<serde::de::IgnoredAny>,
    /// Standalone wizard executable for foreground terminal handoff.
    pub wizard_binary: PathBuf,
    /// Trusted management-tool bindings passed explicitly to standalone Wizard.
    pub wizard_tools_config: Option<PathBuf>,
    /// Permit environment transfers from this CLI. Launchers may also disable them.
    pub environment_switching: bool,
    /// Display engine-measured context and tool-result sizes in the transcript.
    pub execution_sizes: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            error_socket: None,
            prompt_history_path: None,
            prompt_history_dir: None,
            _retired_exec_stats_path: None,
            terminal_requester_ssh: None, terminal_targets: Default::default(),
            execution_sizes: true,
            environment_switching: true,
            wizard_binary: PathBuf::from("mrc-wizard"),
            wizard_tools_config: None,
        }
    }
}

fn absolute_path<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<PathBuf>, D::Error> {
    let path = Option::<PathBuf>::deserialize(d)?;
    if path.as_ref().is_some_and(|p| !p.is_absolute()) {
        return Err(de::Error::custom("expected an absolute file path"));
    }
    Ok(path)
}
impl Preferences {
    pub fn prompt_history_dir(&self) -> Option<PathBuf> {
        self.prompt_history_dir.clone()
    }
}

type Keys=HashMap<(KeyCode,KeyModifiers),Option<String>>;
#[derive(Debug,Default,Deserialize,PartialEq)]
#[serde(rename_all="snake_case")]
pub(crate) enum MapMode {#[default] Merge,Replace}
#[derive(Debug,Default)]
struct Layer {mode:MapMode,all:Keys,insert:Keys,command:Keys}
#[derive(Debug)]
pub struct Bindings {layers:Vec<Layer>,goal:Keys,goal_command:Keys}
impl Default for Bindings {
    fn default()->Self {
        let defaults:Layer=serde_yaml::from_str(BUNDLED_KEYBINDINGS).expect("bundled keybindings");
        Self {layers:vec![defaults],goal:Keys::new(),goal_command:Keys::new()}
    }
}
impl Bindings {
    fn apply(&mut self,layer:Layer) {
        if layer.mode==MapMode::Replace {self.layers.clear();}
        self.layers.push(layer);
    }
    pub fn select_goal(&mut self,goal:&mrc_wire_session::goal::Goal)->Vec<String>{
        self.goal.clear();
        self.goal_command.clear();
        let mut errors=vec![];
        for command in &goal.commands {
            if let Some(chord)=&command.key {
                match goal_key(chord) {
                    Ok(binding)=>{
                        let (keys,k)=match binding {
                            GoalKey::Direct(k)=>(&mut self.goal,k),
                            GoalKey::Command(k)=>(&mut self.goal_command,k),
                        };
                        if keys.contains_key(&k){errors.push(format!("Duplicate Goal key {chord}"));continue;}
                        let request=serde_json::json!({"goal_id":goal.id,"action":"run","key":chord});
                        keys.insert(k,Some(format!("/cli goal_command {request}")));
                    },
                    Err(e)=>errors.push(format!("{}: {e}",command.name)),
                }
            }
        }
        errors
    }
    pub fn fixed_goal(&mut self) {
        for layer in &mut self.layers {
            for keys in [&mut layer.all,&mut layer.command,&mut layer.insert] {
                for action in keys.values_mut() {
                    if matches!(action.as_deref(),Some("/cli goal_choose"|"/cli goal_previous")) {*action=None;}
                }
            }
        }
    }
    pub fn disable_environment_switching(&mut self) {
        for layer in &mut self.layers {
            for keys in [&mut layer.all,&mut layer.command,&mut layer.insert] {
                for action in keys.values_mut() {
                    if action.as_deref().is_some_and(is_environment_action) { *action=None; }
                }
            }
        }
    }
    /// Check actual effective bindings against the effective alias map. A known
    /// but disabled alias is unbound, not dispatched as a dead shortcut.
    pub fn reconcile_commands(&mut self,aliases:&crate::aliases::Aliases)->Result<(),String> {
        let mut disabled=Layer::default();
        for command in [false,true] {
            let mut keys=std::collections::HashSet::new();
            for layer in &self.layers {keys.extend(layer.all.keys().copied());keys.extend((if command {&layer.command}else{&layer.insert}).keys().copied());}
            for (code,mods) in keys {
                let Some(Some(action))=self.lookup(KeyEvent::new(code,mods),command) else{continue;};
                let words=action.split_whitespace().collect::<Vec<_>>();
                let Some(name)=words.first() else{return Err("Empty keybinding".into());};
                if matches!(*name,"/cli"|"/live"|"/bin"|"/help") {
                    crate::aliases::validate_local_operation(&words)?;
                    if let ["/cli","edit",arg]=words.as_slice(){
                        if !arg.starts_with('{') && serde_json::from_value::<mrc_wire_session::cli::EditAction>(serde_json::Value::String((*arg).into())).is_err(){return Err(format!("Unknown CLI edit action {arg}"));}
                    }
                }else if !aliases.contains(name){return Err(format!("Unknown keybinding command {name}"));}
                else if !aliases.enabled(name){(if command {&mut disabled.command}else{&mut disabled.insert}).insert((code,mods),None);}
            }
        }
        self.apply(disabled);Ok(())
    }
    /// Effective entries for configuration inspection, including explicit unsets.
    pub fn effective(&self)->serde_json::Value {
        let mut modes=serde_json::Map::new();
        for (mode,command) in [("insert",false),("command",true)] {
            let mut keys=std::collections::HashSet::new();
            for layer in &self.layers {keys.extend(layer.all.keys().copied());keys.extend((if command {&layer.command}else{&layer.insert}).keys().copied());}
            let mut entries=std::collections::BTreeMap::new();
            for (code,modifiers) in keys {
                if let Some(action)=self.lookup(KeyEvent::new(code,modifiers),command) {entries.insert(format!("{modifiers:?}+{code:?}"),action);}
            }
            modes.insert(mode.into(),serde_json::json!(entries));
        }
        serde_json::Value::Object(modes)
    }
    pub fn command(&self,event:KeyEvent)->Option<&str>{self.lookup(event,false).flatten()}
    /// Goal Esc bindings are one-shot command-mode actions, not Alt chords.
    pub fn command_mode_goal(&self,event:KeyEvent)->bool {
        self.goal_command.contains_key(&normalize(event.code,event.modifiers))
    }
    pub fn lookup(&self,event:KeyEvent,command:bool)->Option<Option<&str>> {
        let key=normalize(event.code,event.modifiers);
        if command && let Some(action)=self.goal_command.get(&key){return Some(action.as_deref());}
        if let Some(action)=self.goal.get(&key){return Some(action.as_deref());}
        for layer in self.layers.iter().rev() {
            if let Some(value)=(if command {&layer.command}else{&layer.insert}).get(&key).or_else(||layer.all.get(&key)){
                return Some(value.as_deref());
            }
        }
        None
    }
}
pub(crate) fn is_environment_action(action: &str) -> bool {
    let mut words=action.split_whitespace();
    match words.next() {
        Some("/env"|"/wizard")=>true,
        Some("/cli")=>matches!(words.next(),Some("spawn"|"wizard_open"|"environment_switch")),
        _=>false,
    }
}
/// Resolve a shortcut against the same freshly read command list used for execution.
pub fn bound_goal_command<'a>(
    commands: &'a [mrc_wire_session::goal::ShellCommand],
    chord: &str,
) -> Result<&'a mrc_wire_session::goal::ShellCommand, String> {
    let pressed = goal_key(chord)?;
    let mut matching = commands.iter().filter(|command| {
        command.key.as_deref().and_then(|binding| goal_key(binding).ok()) == Some(pressed)
    });
    let command = matching.next().ok_or_else(|| format!("No Goal command bound to {chord}"))?;
    if matching.next().is_some() {
        return Err(format!("Multiple Goal commands bound to {chord}"));
    }
    Ok(command)
}

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
enum GoalKey {
    Direct((KeyCode,KeyModifiers)),
    Command((KeyCode,KeyModifiers)),
}
fn goal_key(value:&str)->Result<GoalKey,String> {
    let value=value.to_ascii_lowercase();
    if let Some(suffix)=value.strip_prefix("esc+") {
        key(suffix).map(GoalKey::Command)
    }else{
        key(&value).map(GoalKey::Direct)
    }
}

fn key(value: &str) -> Result<(KeyCode, KeyModifiers), String> {
    let value = value.to_ascii_lowercase();
    let mut parts = value.split('+').collect::<Vec<_>>();
    let name = parts.pop().unwrap_or_default();
    let mut modifiers = KeyModifiers::empty();
    for part in parts {
        let modifier = match part {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return Err(format!("unknown modifier: {part}")),
        };
        if modifiers.contains(modifier) {
            return Err("duplicate modifier".into());
        }
        modifiers.insert(modifier);
    }
    let code = match name {
        "enter" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "esc" => KeyCode::Esc,
        "space" => KeyCode::Char(' '),
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        _ if name.starts_with('f') && name.len() > 1 => KeyCode::F(
            name[1..]
                .parse::<u8>()
                .ok()
                .filter(|n| (1..=12).contains(n))
                .ok_or("expected f1–f12")?,
        ),
        _ if name.chars().count() == 1 => KeyCode::Char(name.chars().next().unwrap()),
        _ => return Err(format!("unknown key: {name}")),
    };
    Ok(normalize(code, modifiers))
}
fn normalize(code: KeyCode, modifiers: KeyModifiers) -> (KeyCode, KeyModifiers) {
    let code = match code {
        KeyCode::Char(c) if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SHIFT) => {
            KeyCode::Char(c.to_ascii_lowercase())
        }
        _ => code,
    };
    // Traditional terminals encode these control keys identically.
    match (code, modifiers) {
        (KeyCode::Char('i'), KeyModifiers::CONTROL) => (KeyCode::Tab, KeyModifiers::empty()),
        (KeyCode::Char('m'), KeyModifiers::CONTROL) => (KeyCode::Enter, KeyModifiers::empty()),
        (KeyCode::Char('h'), KeyModifiers::CONTROL) => (KeyCode::Backspace, KeyModifiers::empty()),
        _ => (code, modifiers),
    }
}
impl<'de> Deserialize<'de> for Layer {
    fn deserialize<D:serde::Deserializer<'de>>(d:D)->Result<Self,D::Error>{
        use serde_yaml::Value;
        fn bind(keys:&mut Keys,name:&str,value:Value)->Result<(),String>{
            let target=match value {Value::Null=>None,Value::String(s) if !s.contains(['\r','\n']) && s.split_whitespace().next().is_some_and(|n|
                n.strip_prefix('/').is_some_and(|name| !name.is_empty() && name.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'-') && !name.ends_with('-')))=>Some(s),
                _=>return Err(format!("Invalid keybinding for {name}"))};
            if keys.insert(key(name)?,target).is_some(){return Err(format!("Duplicate binding {name}"));}Ok(())
        }
        let mut layer=Self::default();
        for (name,v) in serde_yaml::Mapping::deserialize(d)? {
            let name=name.as_str().ok_or_else(||de::Error::custom("expected key or mode"))?;
            if name=="mode" {layer.mode=serde_yaml::from_value(v).map_err(de::Error::custom)?;continue;}
            let keys=match name{"command"=>&mut layer.command,"insert"=>&mut layer.insert,"all_modes"=>&mut layer.all,
                _=>{bind(&mut layer.all,&name,v).map_err(de::Error::custom)?;continue;}};
            let map=v.as_mapping().ok_or_else(||de::Error::custom("expected mode mapping"))?;
            for (k,v) in map {bind(keys,k.as_str().ok_or_else(||de::Error::custom("expected key name"))?,v.clone()).map_err(de::Error::custom)?;}
        }
        Ok(layer)
    }
}
impl<'de> Deserialize<'de> for Bindings {
    fn deserialize<D:serde::Deserializer<'de>>(d:D)->Result<Self,D::Error>{
        let mut result=Self::default();
        result.apply(Layer::deserialize(d)?);
        Ok(result)
    }
}
use presentation_config::Error;
pub fn preferences(entry:&mrc_entry_config::Entry, path:&Path) -> Result<Preferences, Error> {
    let mut prefs:Preferences=if let Some(file)=&entry.paths.cli_preferences {
        use std::io::Read;
        let mut bytes=Vec::new();
        std::fs::File::open(file).and_then(|f|f.take(65537).read_to_end(&mut bytes)).map_err(|e|Error::native(Some(file),e))?;
        if bytes.len()>65536 {return Err(Error::validation(Some(file),"CLI preferences exceed 64 KiB".into()));}
        serde_yaml::from_slice(&bytes).map_err(|e|Error::native(Some(file),e))?
    } else {
        serde_yaml::from_value(serde_yaml::Value::Mapping(entry.preferences.clone())).map_err(|e|Error::native(Some(path),e))?
    };
    let history=entry.resource_path("cli.prompt_history_dir").map_err(|e|Error::native(Some(path),e))?;
    let legacy_history=prefs.prompt_history_path.as_ref().map(|p|{
        let mut directory=p.as_os_str().to_os_string();directory.push(".goals");PathBuf::from(directory)
    });
    if legacy_history.as_ref().is_some_and(|p|p!=&history)
        || prefs.prompt_history_dir.as_ref().is_some_and(|p|p!=&history) {
        return Err(Error::validation(Some(path),"CLI preferences disagree with explicit environment resources.cli; migrate configuration before starting".into()));
    }
    prefs.prompt_history_dir=Some(history);
    if entry.resources.get("cli").is_some_and(|cli| cli.get("error_socket").is_some()) {
        prefs.error_socket = Some(entry.resource_path("cli.error_socket").map_err(|e| Error::native(Some(path), e))?);
    }
    Ok(prefs)
}
pub(crate) fn global_map_dir()->std::io::Result<PathBuf> {
    let registry=mrc_entry_config::collection::path()?;
    registry.parent().map(Path::to_path_buf).ok_or_else(||std::io::Error::new(
        std::io::ErrorKind::InvalidInput,"Registry path has no parent directory"))
}
/// Read both scopes before applying either, so a bad lower layer cannot be hidden.
/// Canonical identity avoids applying the same file twice through symlinked roots.
pub(crate) fn map_layers<T:serde::de::DeserializeOwned>(global:&Path,local:&Path,name:&str)
    ->std::io::Result<Vec<T>> {
    use std::{fs,io::{self,Read}};
    let mut seen=Vec::new();
    let mut layers=Vec::new();
    for path in [global.join(name),local.join(name)] {
        let fail=|e: &dyn std::fmt::Display|io::Error::new(io::ErrorKind::InvalidData,format!("{}: {e}",path.display()));
        let file=match fs::File::open(&path) {
            Ok(file)=>file,
            Err(e) if e.kind()==io::ErrorKind::NotFound && !path.is_symlink()=>continue,
            Err(e)=>return Err(fail(&e)),
        };
        let identity=fs::canonicalize(&path).map_err(|e|fail(&e))?;
        if seen.contains(&identity) {continue;}
        seen.push(identity);
        let mut bytes=Vec::new();
        file.take(65537).read_to_end(&mut bytes).map_err(|e|fail(&e))?;
        if bytes.len()>65536 {return Err(fail(&"Map exceeds 64 KiB"));}
        layers.push(serde_yaml::from_slice(&bytes).map_err(|e|fail(&e))?);
    }
    Ok(layers)
}
pub fn bindings_layers(global:&Path,local:&Path)->Result<Bindings,Error>{
    let layers=map_layers::<Layer>(global,local,"keybindings.yaml").map_err(|e|Error::native(None,e))?;
    let mut result=Bindings::default();
    for layer in layers {result.apply(layer);}
    Ok(result)
}
pub fn bindings(dir:&Path)->Result<Bindings,Error>{
    let global=global_map_dir().map_err(|e|Error::native(None,e))?;
    bindings_layers(&global,dir)
}
/// Optional personal words are data, loaded once outside completion/rendering.
pub fn load_vocabulary(dir: &Path) -> Result<Vec<String>, Error> {
    let path = dir.join("vocabulary.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::native(Some(&path),error)),
    };
    let words: Vec<String> =
        serde_json::from_str(&text).map_err(|error| Error::native(Some(&path),error))?;
    if let Some(word) = words
        .iter()
        .find(|word| word.len() < 2 || !word.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return Err(Error::validation(Some(&path),format!("expected ASCII words of at least two letters, got {word:?}")));
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut_goal()->mrc_wire_session::goal::Goal {
        serde_json::from_value(serde_json::json!({
            "id":"g","revision":1,"name":"/g","instructions":"","locations":[],
            "scope_id":"s","runtime_ref":"r","commands":[
                {"name":"alpha","purpose":"first","command":"echo A","key":"esc+1"},
                {"name":"beta","purpose":"second","command":"echo B","key":"ctrl+1"}
            ]
        })).unwrap()
    }

    #[test]
    fn esc_goal_keys_are_mode_specific_and_coexist_with_ctrl_keys() {
        let goal=shortcut_goal();
        let mut bindings=Bindings::default();
        assert!(bindings.select_goal(&goal).is_empty());
        let digit=KeyEvent::new(KeyCode::Char('1'),KeyModifiers::NONE);
        let ctrl=KeyEvent::new(KeyCode::Char('1'),KeyModifiers::CONTROL);
        assert!(bindings.command(digit).is_none());
        assert!(bindings.lookup(digit,true).unwrap().unwrap().contains("esc+1"));
        for mode in [false,true] {
            assert!(bindings.lookup(ctrl,mode).unwrap().unwrap().contains("ctrl+1"));
        }
        assert_eq!(bound_goal_command(&goal.commands,"ESC+1").unwrap().name,"alpha");
        assert_eq!(bound_goal_command(&goal.commands,"CTRL+1").unwrap().name,"beta");
        assert!(bound_goal_command(&goal.commands,"1").is_err());
        let mut empty=goal.clone();
        empty.commands.clear();
        assert!(bindings.select_goal(&empty).is_empty());
        assert!(bindings.lookup(digit,true).is_none());
        assert!(bindings.command(ctrl).is_none());
    }

    #[test]
    fn esc_shortcut_resolves_current_assignment_and_rejects_ambiguity() {
        let mut goal=shortcut_goal();
        goal.commands[1].key=Some("esc+2".into());
        let mut bindings=Bindings::default();
        assert!(bindings.select_goal(&goal).is_empty());
        let action=bindings.lookup(KeyEvent::new(KeyCode::Char('1'),KeyModifiers::NONE),true).unwrap().unwrap();
        let request:serde_json::Value=serde_json::from_str(action.strip_prefix("/cli goal_command ").unwrap()).unwrap();
        let chord=request["key"].as_str().unwrap();
        goal.commands[0].key=Some("esc+2".into());
        goal.commands[1].key=Some("ESC+1".into());
        assert_eq!(bound_goal_command(&goal.commands,chord).unwrap().command,"echo B");
        goal.commands[0].key=Some("esc+1".into());
        assert!(bound_goal_command(&goal.commands,chord).is_err());
        assert_eq!(bindings.select_goal(&goal).len(),1);
        goal.commands.clear();
        assert!(bound_goal_command(&goal.commands,chord).is_err());
    }

    #[test]
    fn malformed_esc_goal_keys_are_not_installed() {
        for invalid in ["esc+","esc+esc+1","esc+wat+1","esc+ctrl+ctrl+1"] {
            let mut goal=shortcut_goal();
            goal.commands.truncate(1);
            goal.commands[0].key=Some(invalid.into());
            let mut bindings=Bindings::default();
            assert_eq!(bindings.select_goal(&goal).len(),1,"{invalid}");
            assert!(bindings.goal_command.is_empty());
            assert!(bound_goal_command(&goal.commands,invalid).is_err());
        }
    }

    #[test]
    fn held_shortcut_uses_current_assignment_after_external_edit() {
        use mrc_wire_session::goal::Goal;
        use serde_json::json;
        let mut goal: Goal = serde_json::from_value(json!({
            "id":"g","revision":1,"name":"/g","instructions":"","locations":[],
            "scope_id":"s","runtime_ref":"r","commands":[
                {"name":"alpha","purpose":"first","command":"echo A","key":"f7"},
                {"name":"beta","purpose":"second","command":"echo B","key":"f8"}
            ]
        })).unwrap();
        let mut bindings=Bindings::default();
        assert!(bindings.select_goal(&goal).is_empty());
        let action=bindings.command(KeyEvent::new(KeyCode::F(7),KeyModifiers::NONE)).unwrap();
        let request:serde_json::Value=serde_json::from_str(action.strip_prefix("/cli goal_command ").unwrap()).unwrap();
        let chord=request["key"].as_str().unwrap();
        assert!(request.get("name").is_none());
        goal.commands[0].key=Some("f8".into());
        goal.commands[1].key=Some("F7".into());
        assert_eq!(bound_goal_command(&goal.commands,chord).unwrap().command,"echo B");
        goal.commands[1].key=None;
        assert!(bound_goal_command(&goal.commands,chord).is_err());
    }

    #[test]
    fn mailbox_archive_is_an_optional_local_selection() {
        let mut entry = mrc_entry_config::Entry::defaults(false).unwrap();
        let path = std::path::Path::new("/test/entry.yaml");
        assert!(super::preferences(&entry, path).unwrap().error_socket.is_none());
        entry.resources.get_mut("cli").unwrap()["error_socket"] = serde_json::json!("/tmp/archive.sock");
        assert_eq!(super::preferences(&entry, path).unwrap().error_socket.as_deref(), Some(std::path::Path::new("/tmp/archive.sock")));
        entry.resources.get_mut("cli").unwrap()["error_socket"] = serde_json::json!("relative.sock");
        assert!(super::preferences(&entry, path).is_err());
    }
    #[test]
    fn prompt_history_path_is_selected_without_statistics_resources() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("history/prompts.jsonl");
        std::fs::write(dir.path().join("config.yaml"), format!(
            "prompt_history_dir: {}\n", history.display()
        )).unwrap();
        let mut entry=mrc_entry_config::Entry::defaults(false).unwrap();
        entry.paths.cli_preferences=Some(dir.path().join("config.yaml"));
        entry.resources.insert("cli".into(),serde_json::json!({"prompt_history_dir":history}));
        let preferences=super::preferences(&entry,dir.path()).unwrap();
        assert_eq!(preferences.prompt_history_dir(),Some(history));
        for name in ["prompt_history_path", "prompt_history_dir"] {
            for value in ["''", "relative/file", "~/file", "123", "[]"] {
                assert!(serde_yaml::from_str::<Preferences>(&format!("{name}: {value}")).is_err());
            }
        }
    }
    #[test]
    fn retired_shell_statistics_preference_is_ignored_without_storage_access() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        let database = dir.path().join("retired/exec.sqlite");
        std::fs::write(&path, format!("exec_stats_path: {}\n", database.display())).unwrap();
        let mut entry = mrc_entry_config::Entry::defaults(false).unwrap();
        assert!(entry.resources["cli"].get("exec_stats_path").is_none());
        entry.paths.cli_preferences = Some(path.clone());
        super::preferences(&entry, &path).unwrap();
        entry.resources.get_mut("cli").unwrap()["exec_stats_path"] = serde_json::json!("retired-relative-path");
        super::preferences(&entry, &path).unwrap();
        assert!(!database.parent().unwrap().exists());
    }
    #[test]
    fn environment_resources_are_required_and_preferences_cannot_select_other_stores() {
        let dir=tempfile::tempdir().unwrap();
        let mut entry=mrc_entry_config::Entry::defaults(false).unwrap();
        entry.paths.cli_preferences=Some(dir.path().join("config.yaml"));
        std::fs::write(dir.path().join("config.yaml"),"prompt_history_dir: /different/history\n").unwrap();
        assert!(super::preferences(&entry,dir.path()).unwrap_err().to_string().contains("disagree"));
        std::fs::write(dir.path().join("config.yaml"),"{}\n").unwrap();
        entry.resources.remove("cli");
        assert!(super::preferences(&entry,dir.path()).is_err());
    }
    #[test]
    fn personal_vocabulary_is_optional_validated_and_file_specific() {
        let directory = tempfile::tempdir().unwrap();
        assert!(load_vocabulary(directory.path()).unwrap().is_empty());
        let path = directory.path().join("vocabulary.json");
        std::fs::write(&path, r#"["hello", "WORLD", "hello"]"#).unwrap();
        assert_eq!(
            load_vocabulary(directory.path()).unwrap(),
            ["hello", "WORLD", "hello"]
        );
        for invalid in [
            "{}",
            "",
            "[1]",
            r#"["a"]"#,
            r#"["two words"]"#,
            r#"["éclair"]"#,
        ] {
            std::fs::write(&path, invalid).unwrap();
            let error = load_vocabulary(directory.path()).unwrap_err();
            assert!(error.to_string().contains("vocabulary.json"), "{error}");
        }
    }
    #[test]
    fn execution_size_preference_defaults_and_validation() {
        assert!(Preferences::default().execution_sizes);
        assert!(
            serde_yaml::from_str::<Preferences>("{}")
                .unwrap()
                .execution_sizes
        );
        assert!(
            !serde_yaml::from_str::<Preferences>("execution_sizes: false")
                .unwrap()
                .execution_sizes
        );
        for invalid in [
            "execution_sizes: 'false'",
            "execution_sizes: []",
            "execution_sizes: true\nexecution_sizes: false",
            "execution_size: true",
        ] {
            assert!(
                serde_yaml::from_str::<Preferences>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn environment_binding_is_generic_and_preserves_line_end() {
        let mut b=Bindings::default();
        let f6=KeyEvent::new(KeyCode::F(6),KeyModifiers::NONE);
        let end=KeyEvent::new(KeyCode::Char('e'),KeyModifiers::CONTROL);
        let visit=KeyEvent::new(KeyCode::Char('w'),KeyModifiers::CONTROL);
        assert_eq!(b.lookup(f6,false),Some(Some("/env")));
        assert_eq!(b.lookup(f6,true),Some(Some("/env")));
        assert_eq!(b.command(end),Some("/cli edit end"));
        b.disable_environment_switching();
        assert_eq!(b.lookup(f6,false),Some(None));
        assert_eq!(b.lookup(f6,true),Some(None));
        assert_eq!(b.command(visit),None);
        assert_eq!(b.command(end),Some("/cli edit end"));
        assert!(!serde_yaml::from_str::<Preferences>("environment_switching: false").unwrap().environment_switching);
    }

    #[test]
    fn bindings_validate() {
        let b: Bindings = serde_yaml::from_str("ctrl+g: /live cli measurement context\n").unwrap();
        assert_eq!(
            b.command(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)),
            Some("/live cli measurement context")
        );
        let component: Bindings = serde_yaml::from_str("ctrl+j: /bin goal goal_list {\"limit\":100}").unwrap();
        assert_eq!(component.command(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
            Some("/bin goal goal_list {\"limit\":100}"));
        for bad in [
            "ctrl+g: /mrc-",
            "ctrl+g: /unknown!",
            "ctrl+g: /pager!",
            "ctrl+g: /live cli measurement context\nctrl+g: /live cli detach",
            "ctrl+i: /live cli measurement context\ntab: /live cli detach",
            "wat+g: /live cli measurement context",
            "ctrl+g: 12",
        ] {
            assert!(serde_yaml::from_str::<Bindings>(bad).is_err(), "{bad}");
        }
        assert!(serde_yaml::from_str::<Preferences>("pager:\n  typo: true").is_err());
    }
}
