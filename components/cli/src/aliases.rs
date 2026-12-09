//! The CLI expands a shortcut once, then dispatches through the normal command catalogue.
use crate::ui_commands::{self, Context};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, io, path::Path};
use crate::config::{MapMode,map_layers};

// Fixed built-in definition; user overrides are loaded separately.
const BUNDLED_COMMANDS: &str = r###"/cancel: {call: /bin host activity_cancel, input: {invocation_id: {from: active_invocation}}}
/status: {call: /bin host session_execution, input: {session_id: {from: session_id}}}
/account: {call: /bin auth account_query, input: {query: {source: identity}, account_id: {from: optional_argument}}}
/quota: {call: /bin auth account_query, input: {query: {source: usage}, account_id: {from: optional_argument}}}
/goals: {call: /bin goal goal_list, input: {limit: 100}}
/last: {call: /cli last_answer, input: {goal_id: {from: goal_id}}}
/consolidate: {call: /cli consolidate, input: {goal_id: {from: goal_id}}}
/detach: {call: /cli detach}
/goal: {builtin: /goal}
/wizard: {builtin: /wizard}
/env: {builtin: /env}
/queue: {builtin: /queue}
/q: {builtin: /queue}
/future-reasoning: {builtin: /future-reasoning}
/reasoning: {builtin: /reasoning}
/steer: {builtin: /steer}
/stats: {builtin: /stats}
/target: {call: /cli target, input: {name: {from: optional_argument}}}
/pause: {builtin: /pause}
/resume: {builtin: /resume}
/inspect: {builtin: /inspect}
/scratch: {builtin: /scratch}
/cmd: {builtin: /cmd}
"###;

struct CommandLayer { mode:MapMode, entries:MapFile }
impl<'de> Deserialize<'de> for CommandLayer {
    fn deserialize<D:serde::Deserializer<'de>>(d:D)->Result<Self,D::Error> {
        use serde::de::Error;
        let mut values=serde_yaml::Mapping::deserialize(d)?;
        let mode=values.remove(serde_yaml::Value::String("mode".into()))
            .map(serde_yaml::from_value).transpose().map_err(D::Error::custom)?.unwrap_or_default();
        let entries:MapFile=serde_yaml::from_value(serde_yaml::Value::Mapping(values)).map_err(D::Error::custom)?;
        validate(&entries).map_err(D::Error::custom)?;
        Ok(Self{mode,entries})
    }
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
enum Binding {
    Builtin {
        builtin: String,
    },
    Call {
        call: String,
        #[serde(default)]
        input: Map<String, Value>,
    },
}
type MapFile = BTreeMap<String, Option<Binding>>;

static DEFAULTS: std::sync::LazyLock<MapFile> = std::sync::LazyLock::new(|| {
    serde_yaml::from_str(BUNDLED_COMMANDS).expect("bundled command aliases")
});
pub struct Aliases(MapFile);
impl Aliases {
    pub fn load(dir: &Path) -> io::Result<Self> {
        Self::load_layers(&crate::config::global_map_dir()?,dir)
    }
    pub fn load_layers(global:&Path,local:&Path)->io::Result<Self> {
        let mut map=DEFAULTS.clone();
        for layer in map_layers::<CommandLayer>(global,local,"commands.yaml")? {
            if layer.mode==MapMode::Replace {map.clear();}
            map.extend(layer.entries);
        }
        Ok(Self(map))
    }
    pub fn disable_environment_switching(&mut self) {
        for binding in self.0.values_mut() {
            let disabled=match binding.as_ref() {
                Some(Binding::Builtin{builtin})=>crate::config::is_environment_action(builtin),
                Some(Binding::Call{call,..})=>crate::config::is_environment_action(call),
                None=>false,
            };
            if disabled {*binding=None;}
        }
    }
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(|(_, v)| v.is_some())
            .map(|(k, _)| k.as_str())
    }
    /// Discover effective shortcuts, including renamed and custom bindings.
    pub fn help_table(&self, columns: usize, target_available: bool) -> String {
        let mut rows = vec![
            ("/help".to_owned(), "List slash commands; /help COMMAND shows command details.".to_owned()),
            ("/cli".to_owned(), "Current client operations.".to_owned()),
            ("/bin".to_owned(), "Configured components.".to_owned()),
            ("/live".to_owned(), "Running components.".to_owned()),
        ];
        for name in self.names().filter(|n| *n != "/target" || target_available) {
            let binding = self.0[name].as_ref().expect("enabled shortcut");
            let definition = if DEFAULTS.get(name) == self.0.get(name) {
                ui_commands::definition(name)
            } else { None };
            let description = if let Some(d) = definition {
                d.help.to_owned()
            } else {
                match binding {
                    Binding::Builtin { builtin } => ui_commands::definition(builtin)
                        .map(|d| d.help.to_owned()).unwrap_or_else(|| format!("Shortcut for {builtin}.")),
                    Binding::Call { call, .. } => format!("Call {call}."),
                }
            };
            rows.push((name.to_owned(), description));
        }
        command_table(&rows, columns)
    }
    pub fn description(&self, name: &str) -> Option<String> {
        let binding = self.0.get(name)?;
        if DEFAULTS.get(name) == Some(binding)
            && let Some(d) = ui_commands::definition(name)
        {
            return Some(ui_commands::help(d));
        }
        match binding.as_ref()? {
            Binding::Builtin { builtin } => ui_commands::definition(builtin)
                .map(|d| ui_commands::help(d).replace(builtin, name)),
            Binding::Call { call, input } => Some(format!(
                "{name} → {call} {}\n",
                Value::Object(input.clone())
            )),
        }
    }
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name) || DEFAULTS.contains_key(name) || ui_commands::definition(name).is_some()
    }
    pub(crate) fn enabled(&self,name:&str)->bool {self.0.get(name).is_some_and(Option::is_some)}
    pub fn cancels_activity(&self,name:&str)->bool{
        match self.0.get(name).and_then(Option::as_ref){
            Some(Binding::Builtin{builtin})=>builtin=="/cancel",
            Some(Binding::Call{call,input})=>call=="/bin host activity_cancel"&&input.values().any(|v|uses(v,"active_invocation")),
            None=>false,
        }
    }
    pub fn enabled_status(&self)->bool {matches!(self.0.get("/status").and_then(Option::as_ref),Some(Binding::Call{call,..}) if call=="/bin host session_execution")}
    pub fn needs_activity(&self, name: &str) -> bool {
        match self.0.get(name).and_then(Option::as_ref) {
            Some(Binding::Builtin { builtin }) => matches!(builtin.as_str(),"/cancel"|"/pause"|"/resume"),
            Some(Binding::Call { input, .. }) => {
                input.values().any(|v| uses(v, "active_invocation"))
            }
            None => false,
        }
    }
    pub fn expand(&self, line: &str, ctx: Context) -> Result<String, String> {
        let text = line.trim_start();
        let (name, args) = text
            .split_once(char::is_whitespace)
            .map_or((text, ""), |(n, a)| (n, a.trim()));
        let Some(binding) = self.0.get(name) else {
            if DEFAULTS.contains_key(name) || ui_commands::definition(name).is_some() {
                return Err(format!("Disabled command {name}.\n"));
            }
            return Ok(line.to_owned());
        };
        let Some(binding) = binding else {
            return Err(format!("Disabled command {name}.\n"));
        };
        match binding {
            Binding::Builtin { builtin } => Ok(format!("{builtin} {args}").trim_end().to_owned()),
            Binding::Call { call, input } => {
                let consumes = input
                    .values()
                    .any(|v| uses(v, "arguments") || uses(v, "optional_argument"));
                if !args.is_empty() && !consumes {
                    return Err(format!("{name} takes no arguments.\n"));
                }
                let mut fields = Map::new();
                for (k, v) in input {
                    if let Some(v) = resolve(v, args, ctx)? {
                        fields.insert(k.clone(), v);
                    }
                }
                Ok(format!("{call} {}", Value::Object(fields)))
            }
        }
    }
}
pub(crate) fn validate_local_operation(words:&[&str])->Result<(),String> {
    let op=match words { ["/cli",op,..]|["/live","cli",op,..]=>op,_=>return Ok(()) };
    let description=mrc_wire_session::cli::live_description();
    let commands=description.commands().map_err(|e|e.to_string())?;
    if !commands.iter().any(|c|c.operation==*op){return Err(format!("Unknown local CLI operation {op}"));}
    Ok(())
}
fn validate(map:&MapFile)->Result<(),String> {
    let identifier=|s:&str|!s.is_empty() && s.bytes().all(|b|b.is_ascii_alphanumeric() || matches!(b,b'_'|b'-'));
    for (name,binding) in map {
        let valid=name.strip_prefix('/').is_some_and(identifier)
            && !matches!(name.as_str(),"/cli"|"/bin"|"/live"|"/help")
            && match binding {
                None=>true,
                Some(Binding::Builtin{builtin})=>ui_commands::definition(builtin).is_some(),
                Some(Binding::Call{call,..})=>{
                    let words=call.split_whitespace().collect::<Vec<_>>();
                    validate_local_operation(&words).map_err(|e|format!("{name}: {e}"))?;
                    (matches!(&words[..],["/cli",op] if identifier(op))
                        || matches!(&words[..],["/live"|"/bin",owner,op] if identifier(owner)&&identifier(op)))
                        && input_valid(binding)
                }
            };
        if !valid {return Err(format!("Invalid binding for {name}"));}
    }
    Ok(())
}
fn marker(v: &Value) -> Option<&str> {
    let object = v.as_object()?;
    (object.len() == 1)
        .then(|| object.get("from")?.as_str())
        .flatten()
}
#[cfg(test)]
mod help_table_tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn cells_wrap_independently_and_are_top_aligned() {
        let rows = vec![("/a".into(), "one two three four five six seven eight nine ten".into()),
            ("/long-command-name".into(), "Short.".into())];
        let table = command_table(&rows, 32);
        let lines: Vec<_> = table.lines().collect();
        let first = lines.iter().position(|line| line.starts_with("/a ")).unwrap();
        assert!(lines[first].ends_with("one two three"));
        assert!(lines[first + 1].split('│').next().unwrap().trim().is_empty());
        let second = lines.iter().position(|line| line.starts_with("/long-command-")).unwrap();
        assert!(lines[second].ends_with("Short."));
        assert!(lines[second + 1].starts_with("name"));
        assert!(lines[second + 1].ends_with("│ "));
    }

    #[test]
    fn width_is_display_cells_and_is_recomputed_for_each_render() {
        let rows = vec![("/界e\u{301}".into(), "Wide 界 and combining e\u{301}; a-long-unbroken-description".into())];
        for columns in [8, 12, 20, 40, 80, 120] {
            let table = command_table(&rows, columns);
            let separator = table.lines().next().unwrap().split('│').next().unwrap();
            let cell_width = UnicodeWidthStr::width(separator);
            for line in table.lines() {
                assert!(UnicodeWidthStr::width(line) < columns, "{columns}: {line}");
                assert_eq!(UnicodeWidthStr::width(line.split('│').next().unwrap()), cell_width);
            }
        }
        assert!(command_table(&rows, 4).lines().all(|line| UnicodeWidthStr::width(line) < 4));
    }

    #[test]
    fn effective_bindings_and_target_visibility_are_preserved() {
        let mut aliases = Aliases(DEFAULTS.clone());
        aliases.0.insert("/last".into(), None);
        aliases.0.insert("/custom".into(), Some(Binding::Builtin { builtin: "/goal".into() }));
        aliases.0.insert("/status".into(), Some(Binding::Call { call: "/bin other inspect".into(), input: Map::new() }));
        let table = aliases.help_table(160, false);
        assert!(!table.contains("/last"));
        assert!(!table.contains("/target"));
        assert!(table.contains("/custom"));
        assert!(table.contains("Choose a Goal"));
        assert!(table.contains("Call /bin other inspect."));
        assert!(aliases.help_table(160, true).contains("/target"));
    }
}

/// Wrap each cell independently; never rely on terminal auto-wrap for alignment.
fn command_table(rows: &[(String, String)], columns: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    // Leave the final terminal cell unused to avoid pending auto-wrap.
    let width = columns.saturating_sub(1).max(1);
    let mut out = String::new();
    if width < 7 {
        // Two readable cells plus a separator cannot fit: retain all text vertically.
        for (command, description) in rows {
            for text in [command, description] {
                for line in crate::stats::wrap(text, width) {
                    out.push_str(&line);
                    out.push('\n');
                }
            }
            out.push('\n');
        }
        return out;
    }
    let command_width = rows.iter().map(|(name, _)| UnicodeWidthStr::width(name.as_str()))
        .max().unwrap_or(7).max(7).min((width - 3) / 2);
    let description_width = width - command_width - 3;
    let mut row = |command: &str, description: &str| {
        let left = crate::stats::wrap(command, command_width);
        let right = crate::stats::wrap(description, description_width);
        for index in 0..left.len().max(right.len()) {
            let a = left.get(index).map(String::as_str).unwrap_or("");
            let b = right.get(index).map(String::as_str).unwrap_or("");
            out.push_str(a);
            out.push_str(&" ".repeat(command_width.saturating_sub(UnicodeWidthStr::width(a))));
            out.push_str(" │ ");
            out.push_str(b);
            out.push('\n');
        }
    };
    row("Command", "Description");
    row(&"─".repeat(command_width), &"─".repeat(description_width));
    for (command, description) in rows { row(command, description); }
    out
}

fn uses(v: &Value, which: &str) -> bool {
    marker(v) == Some(which)
        || match v {
            Value::Object(m) => m.values().any(|v| uses(v, which)),
            Value::Array(a) => a.iter().any(|v| uses(v, which)),
            _ => false,
        }
}
fn input_valid(binding: &Option<Binding>) -> bool {
    fn valid(v: &Value) -> bool {
        if let Some(m) = marker(v) {
            return matches!(
                m,
                "arguments"
                    | "optional_argument"
                    | "active_invocation"
                    | "goal_id"
                    | "session_id"
                    | "queue_id"
            );
        }
        match v {
            Value::Object(m) => m.values().all(valid),
            Value::Array(a) => a.iter().all(valid),
            _ => true,
        }
    }
    match binding {
        Some(Binding::Call { input, .. }) => input.values().all(valid),
        _ => true,
    }
}
fn resolve(v: &Value, args: &str, ctx: Context) -> Result<Option<Value>, String> {
    if let Some(from) = marker(v) {
        let result = match from {
            "arguments" if !args.is_empty() => Some(json!(args)),
            "optional_argument" if args.is_empty() => return Ok(None),
            "optional_argument" if !args.contains(char::is_whitespace) => Some(json!(args)),
            "goal_id" => Some(json!(ctx.goal)),
            "session_id" => ctx.session.map(|id| json!(id)),
            "queue_id" => ctx.queue.map(|id| json!(id)),
            "active_invocation" => ctx.run.map(|id| json!(id)),
            _ => None,
        };
        return result
            .map(Some)
            .ok_or_else(|| format!("Missing or ambiguous {from}. Command was not sent.\n"));
    }
    Ok(Some(match v {
        Value::Object(m) => {
            let mut output = Map::new();
            for (k, v) in m {
                if let Some(v) = resolve(v, args, ctx)? {
                    output.insert(k.clone(), v);
                }
            }
            Value::Object(output)
        }
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|v| resolve(v, args, ctx)?.ok_or("Missing array value".into()))
                .collect::<Result<_, String>>()?,
        ),
        v => v.clone(),
    }))
}
