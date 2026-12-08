mod picker;
mod store;
mod ui;

use picker::{InputItem, Picker};
use std::{
    collections::HashSet,
    env,
    io::{self, BufRead, IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

const HELP: &str = "Usage: mrc-bubblepicker [--group ID] [--history PATH] [display options]\n\nRead identifier<TAB>print[<TAB>selector] lines from stdin. Display names in an alternate-screen\nterminal picker. Press an assigned key to return its identifier on stdout.\n/ enters search; type to filter, arrows navigate, Enter selects and assigns a key.\nSpace selects the second remembered item. Escape/Ctrl-C cancels. Up/Down and PageUp/PageDown scroll.\n\nHistory: $XDG_STATE_HOME/bubblepicker/history.json, or\n$HOME/.local/state/bubblepicker/history.json. --group ID isolates list order and keys; --history overrides the storage file.\nDisplay options (literal matches within print only):\n  --delimiter STRING        Delimiter to style (disabled by default)\n  --delimiter-color COLOR   Named color, 0-255, or #RRGGBB (default: dark-grey)\n  --delimiter-margin TEXT   Text before and after each delimiter (default: one space)\nSelector chooses shortcut keys; omitted/empty uses print.\nExit status: 0 selected, 1 cancelled/empty input, 2 error.";

fn parse_input(reader: impl BufRead) -> io::Result<Vec<InputItem>> {
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line?;
        if line.is_empty() {
            continue;
        }
        let (id, rest) = line.split_once('\t').ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("line {}: expected identifier<TAB>name", index + 1),
            )
        })?;
        let (name, selector) = rest.split_once('\t').unwrap_or((rest, rest));
        if selector.contains('\t') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("line {}: expected at most three fields", index + 1),
            ));
        }
        let selector = if selector.is_empty() { name } else { selector };
        if id.is_empty() || id.chars().any(char::is_control) || name.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("line {}: identifier and name must be nonempty; identifier must not contain controls", index+1)));
        }
        if !seen.insert(id.to_string()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("line {}: duplicate identifier", index + 1),
            ));
        }
        items.push(InputItem {
            id: id.into(),
            name: name.into(),
            selector: selector.into(),
        });
    }
    Ok(items)
}

fn run() -> Result<u8, Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let mut path = None;
    let mut group = None;
    let mut display = ui::DisplayOptions::default();
    let mut display_args = HashSet::new();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!("{HELP}");
                return Ok(0);
            }
            Some("--version" | "-V") => {
                println!("mrc-bubblepicker {}", env!("CARGO_PKG_VERSION"));
                return Ok(0);
            }
            Some("--group") if group.is_none() => {
                let id = args
                    .next()
                    .ok_or("--group requires an identifier")?
                    .into_string()
                    .map_err(|_| "group identifier must be UTF-8")?;
                if id.is_empty() || id.chars().any(char::is_control) {
                    return Err("group identifier must be nonempty and contain no controls".into());
                }
                group = Some(id);
            }
            Some("--history") if path.is_none() => {
                path = Some(PathBuf::from(
                    args.next().ok_or("--history requires a path")?,
                ))
            }
            Some(flag @ ("--delimiter" | "--delimiter-color" | "--delimiter-margin")) => {
                if !display_args.insert(flag.to_string()) {
                    return Err("repeated display option".into());
                }
                let value = args
                    .next()
                    .ok_or("display option requires a value")?
                    .into_string()
                    .map_err(|_| "display option must be UTF-8")?;
                match flag {
                    "--delimiter" => {
                        if value.is_empty() || value.chars().any(char::is_control) {
                            return Err("delimiter must be nonempty and contain no controls".into());
                        }
                        display.delimiter = Some(value);
                    }
                    "--delimiter-color" => {
                        display.color = ui::parse_color(&value).ok_or(
                            "unknown delimiter color (use a named color, 0-255, or #RRGGBB)",
                        )?
                    }
                    "--delimiter-margin" => {
                        if value.chars().any(char::is_control) {
                            return Err("delimiter margin must contain no controls".into());
                        }
                        display.margin = value;
                    }
                    _ => unreachable!(),
                }
            }
            _ => return Err("unknown or repeated argument; use --help".into()),
        }
    }
    if io::stdin().is_terminal() {
        return Err("pipe identifier<TAB>name lines into mrc-bubblepicker".into());
    }
    let input = parse_input(io::stdin().lock())?;
    if input.is_empty() {
        return Ok(1);
    }
    let path = match path {
        Some(p) => p,
        None => {
            let base = env::var_os("XDG_STATE_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))
                .ok_or("set HOME, XDG_STATE_HOME, or --history")?;
            base.join("bubblepicker/history.json")
        }
    };
    let (mut store, mut history) = store::Store::open(path, group)?;
    let available = input.iter().map(|i| i.id.clone()).collect();
    let mut picker = Picker::new(input, &history);
    let Some(id) = ui::pick(&picker, &display)? else {
        return Ok(1);
    };
    let wall: u64 = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_micros()
        .try_into()?;
    let latest = history
        .items
        .iter()
        .filter_map(|i| i.selected_at)
        .max()
        .unwrap_or(0);
    let now = wall.max(latest.checked_add(1).ok_or("history timestamp overflow")?);
    let id = picker
        .select_id(&id, now)
        .ok_or("selected identifier not found")?;
    history.update(&picker, &available);
    store.save(&history)?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{id}")?;
    stdout.flush()?;
    Ok(0)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("mrc-bubblepicker: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_optional_selector() {
        let items = parse_input(&b"id\t/vol/visible\tsecret\nother\tName\t\n"[..]).unwrap();
        assert_eq!(items[0].name, "/vol/visible");
        assert_eq!(items[0].selector, "secret");
        assert_eq!(items[1].selector, "Name");
        assert!(parse_input(&b"id\tName\tselector\textra\n"[..]).is_err());
    }
    #[test]
    fn input_identifiers_and_names() {
        let items = parse_input(&b"stable-id\tVisible name\nother\tVisible name\n"[..]).unwrap();
        assert_eq!(items[0].id, "stable-id");
        assert_eq!(items[0].name, "Visible name");
        assert!(parse_input(&b"id\tOne\nid\tTwo\n"[..]).is_err());
        assert!(parse_input(&b"missing delimiter\n"[..]).is_err());
    }
}
