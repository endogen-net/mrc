use crate::picker::Picker;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::{Color, Print, ResetColor, SetForegroundColor},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use unicode_width::UnicodeWidthChar;

pub struct DisplayOptions {
    pub delimiter: Option<String>,
    pub color: Color,
    pub margin: String,
}

impl Default for DisplayOptions {
    fn default() -> Self {
        Self {
            delimiter: None,
            color: Color::DarkGrey,
            margin: " ".into(),
        }
    }
}

pub fn parse_color(value: &str) -> Option<Color> {
    if let Ok(index) = value.parse::<u8>() {
        return Some(Color::AnsiValue(index));
    }
    if let Some(hex) = value.strip_prefix('#') {
        if hex.len() != 6 {
            return None;
        }
        let rgb = u32::from_str_radix(hex, 16).ok()?;
        return Some(Color::Rgb {
            r: (rgb >> 16) as u8,
            g: (rgb >> 8) as u8,
            b: rgb as u8,
        });
    }
    Color::try_from(value.to_ascii_lowercase().replace('-', "_").as_str()).ok()
}

// Clip the expanded text as a whole, retaining style boundaries and terminal-cell widths.
fn label_spans(text: &str, options: &DisplayOptions, width: usize) -> Vec<(String, bool)> {
    let mut spans = Vec::new();
    if let Some(delimiter) = options.delimiter.as_deref().filter(|d| !d.is_empty()) {
        let mut parts = text.split(delimiter);
        spans.push((parts.next().unwrap_or_default().to_string(), false));
        for part in parts {
            spans.push((options.margin.clone(), false));
            spans.push((delimiter.to_string(), true));
            spans.push((options.margin.clone(), false));
            spans.push((part.to_string(), false));
        }
    } else {
        spans.push((text.to_string(), false));
    }
    let mut remaining = width;
    let mut result = Vec::new();
    for (text, colored) in spans {
        let clipped = clipped(&text, remaining);
        let complete = clipped.chars().count() == text.chars().count();
        remaining = remaining.saturating_sub(
            clipped
                .chars()
                .map(|c| c.width().unwrap_or(0))
                .sum::<usize>(),
        );
        result.push((clipped, colored));
        if !complete {
            break;
        }
    }
    result
}

struct Terminal {
    tty: File,
    restoration_attempted: bool,
}
impl Terminal {
    fn enter() -> io::Result<Self> {
        let tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
        terminal::enable_raw_mode()?;
        let mut terminal = Self {
            tty,
            restoration_attempted: false,
        };
        execute!(terminal.tty, EnterAlternateScreen, Hide)?;
        Ok(terminal)
    }
    fn restore(&mut self) -> io::Result<()> {
        self.restoration_attempted = true;
        // Attempt both operations even if restoring the display fails.
        let display = execute!(self.tty, ResetColor, Show, LeaveAlternateScreen);
        let raw = terminal::disable_raw_mode();
        match (display, raw) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
            (Err(display), Err(raw)) => Err(io::Error::new(
                display.kind(),
                format!("display restoration: {display}; raw-mode restoration: {raw}"),
            )),
        }
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        if !self.restoration_attempted {
            if let Err(error) = self.restore() {
                eprintln!("mrc-bubblepicker: terminal restoration failed: {error}");
            }
        }
    }
}

fn restored_selection(
    selection: io::Result<Option<String>>,
    cleanup: io::Result<()>,
) -> io::Result<Option<String>> {
    match (selection, cleanup) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Err(error),
        (Err(primary), Err(cleanup)) => Err(io::Error::new(
            primary.kind(),
            format!("{primary}; terminal restoration also failed: {cleanup}"),
        )),
    }
}

// Never render terminal controls from supplied labels; preserve the original data.
fn clipped(text: &str, width: usize) -> String {
    let mut used = 0;
    text.chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= width
        })
        .collect()
}

fn draw(
    tty: &mut File,
    picker: &Picker,
    offset: usize,
    options: &DisplayOptions,
    search: &Option<String>,
    cursor: usize,
) -> io::Result<usize> {
    let (width, height) = terminal::size()?;
    let list_start = if search.is_some() { 3 } else { 2 };
    let rows = usize::from(height.saturating_sub(list_start + 1)).max(1);
    if search.is_none() && picker.items.is_empty() {
        queue!(
            tty,
            Clear(ClearType::All),
            MoveTo(0, 0),
            Print(clipped(
                "press / to search",
                width.saturating_sub(1) as usize
            ))
        )?;
        tty.flush()?;
        return Ok(rows);
    }
    queue!(
        tty,
        Clear(ClearType::All),
        MoveTo(0, 0),
        Print(clipped(
            if search.is_some() {
                "Search — Enter selects · Esc returns"
            } else {
                "mrc-bubblepicker — / search · key selects · Space: second · Esc cancels"
            },
            width.saturating_sub(1) as usize
        ))
    )?;
    let entries: Vec<_> = if let Some(query) = search {
        picker
            .search(query)
            .iter()
            .map(|i| (i.name.as_str(), None))
            .collect()
    } else {
        picker
            .items
            .iter()
            .map(|i| (i.name.as_str(), Some(i.key)))
            .collect()
    };
    let prompt = match search {
        Some(query) => format!("/ {query}"),
        None => "Press / to find another item".into(),
    };
    if height > 2 {
        queue!(
            tty,
            MoveTo(0, 1),
            Print(clipped(&prompt, width.saturating_sub(1) as usize))
        )?;
    }
    if search.is_some() && height > 3 {
        queue!(
            tty,
            MoveTo(0, 2),
            SetForegroundColor(Color::DarkGrey),
            Print("-".repeat(width.saturating_sub(1) as usize)),
            ResetColor
        )?;
    }
    for (row, (name, key)) in entries.iter().skip(offset).take(rows).enumerate() {
        if row + list_start as usize >= height.saturating_sub(1) as usize {
            break;
        }
        queue!(tty, MoveTo(0, row as u16 + list_start))?;
        let prefix_width = if search.is_some() {
            queue!(tty, Print(if offset + row == cursor { "> " } else { "  " }))?;
            2
        } else {
            queue!(
                tty,
                SetForegroundColor(Color::DarkGrey),
                Print(" ["),
                SetForegroundColor(Color::Cyan),
                Print(key.unwrap_or(' ')),
                SetForegroundColor(Color::DarkGrey),
                Print("]"),
                ResetColor,
                Print(" ")
            )?;
            5
        };
        for (text, colored) in label_spans(
            name,
            options,
            width.saturating_sub(prefix_width + 1) as usize,
        ) {
            if colored {
                queue!(tty, SetForegroundColor(options.color))?;
            } else {
                queue!(tty, ResetColor)?;
            }
            queue!(tty, Print(text))?;
        }
        queue!(tty, ResetColor)?;
    }
    if height > 1 {
        let status = format!(
            "{}–{} / {} · {} shortcuts · {} searchable",
            if entries.is_empty() { 0 } else { offset + 1 },
            (offset + rows).min(entries.len()),
            entries.len(),
            picker.items.len(),
            picker.available.len()
        );
        queue!(
            tty,
            MoveTo(0, height - 1),
            Print(clipped(&status, width.saturating_sub(1) as usize))
        )?;
    }
    tty.flush()?;
    Ok(rows)
}

// Space always means the second item in the full recency list, not the viewport.
fn selection_key(picker: &Picker, pressed: char) -> Option<char> {
    if pressed == ' ' {
        picker.items.get(1).map(|item| item.key)
    } else {
        picker
            .items
            .iter()
            .find(|item| item.key == pressed)
            .map(|item| item.key)
    }
}

pub fn pick(picker: &Picker, options: &DisplayOptions) -> io::Result<Option<String>> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut registrations = Vec::new();
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ] {
        registrations.push(signal_hook::flag::register(signal, Arc::clone(&cancelled))?);
    }
    let result = (|| {
        let mut terminal = Terminal::enter()?;
        let selection = (|| {
            let mut offset = 0;
            let mut search: Option<String> = None;
            let mut cursor = 0usize;
            let mut rows = draw(&mut terminal.tty, picker, offset, options, &search, cursor)?;
            loop {
                if cancelled.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                if !event::poll(Duration::from_millis(100))? {
                    continue;
                }
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                        KeyCode::Esc => {
                            if search.take().is_none() {
                                return Ok(None);
                            }
                            offset = 0;
                            cursor = 0;
                        }
                        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            return Ok(None)
                        }
                        KeyCode::Enter if search.is_some() => {
                            if let Some(item) =
                                picker.search(search.as_deref().unwrap()).get(cursor)
                            {
                                return Ok(Some(item.id.clone()));
                            }
                        }
                        KeyCode::Backspace if search.is_some() => {
                            search.as_mut().unwrap().pop();
                            cursor = 0;
                            offset = 0;
                        }
                        KeyCode::Char('/') if search.is_none() => {
                            search = Some(String::new());
                            cursor = 0;
                            offset = 0;
                        }
                        KeyCode::Char(c)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            if let Some(query) = search.as_mut() {
                                query.push(c);
                                cursor = 0;
                                offset = 0;
                            } else if let Some(key) = selection_key(picker, c) {
                                return Ok(picker
                                    .items
                                    .iter()
                                    .find(|i| i.key == key)
                                    .map(|i| i.id.clone()));
                            }
                        }
                        KeyCode::Down
                        | KeyCode::Up
                        | KeyCode::PageDown
                        | KeyCode::PageUp
                        | KeyCode::Home
                        | KeyCode::End
                            if search.is_some() =>
                        {
                            let count = picker.search(search.as_deref().unwrap()).len();
                            cursor = match key.code {
                                KeyCode::Down => cursor.saturating_add(1),
                                KeyCode::Up => cursor.saturating_sub(1),
                                KeyCode::PageDown => cursor.saturating_add(rows),
                                KeyCode::PageUp => cursor.saturating_sub(rows),
                                KeyCode::Home => 0,
                                _ => count.saturating_sub(1),
                            }
                            .min(count.saturating_sub(1));
                            if cursor < offset {
                                offset = cursor;
                            }
                            if cursor >= offset + rows {
                                offset = cursor + 1 - rows;
                            }
                        }
                        KeyCode::Down => {
                            offset = (offset + 1).min(picker.items.len().saturating_sub(rows))
                        }
                        KeyCode::Up => offset = offset.saturating_sub(1),
                        KeyCode::PageDown => {
                            offset = (offset + rows).min(picker.items.len().saturating_sub(rows))
                        }
                        KeyCode::PageUp => offset = offset.saturating_sub(rows),
                        KeyCode::Home => offset = 0,
                        KeyCode::End => offset = picker.items.len().saturating_sub(rows),
                        _ => {}
                    },
                    Event::Resize(_, _) => offset = 0,
                    _ => continue,
                }
                rows = draw(&mut terminal.tty, picker, offset, options, &search, cursor)?;
            }
        })();
        restored_selection(selection, terminal.restore())
    })();
    for id in registrations {
        signal_hook::low_level::unregister(id);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restoration_failure_blocks_selection_and_cancellation() {
        for selected in [None, Some("id".into())] {
            let result = restored_selection(Ok(selected), Err(io::Error::other("restore failed")));
            assert_eq!(result.unwrap_err().to_string(), "restore failed");
        }
        assert_eq!(
            restored_selection(Ok(Some("id".into())), Ok(())).unwrap(),
            Some("id".into())
        );
    }
    #[test]
    fn restoration_failure_preserves_primary_error() {
        let error = restored_selection(
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "draw failed")),
            Err(io::Error::other("restore failed")),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(error.to_string().contains("draw failed"));
        assert!(error.to_string().contains("restore failed"));
    }
    #[test]
    fn styled_delimiters_clip_after_expansion() {
        let options = DisplayOptions {
            delimiter: Some("::".into()),
            ..DisplayOptions::default()
        };
        assert_eq!(
            label_spans("a::界", &options, 8),
            vec![
                ("a".into(), false),
                (" ".into(), false),
                ("::".into(), true),
                (" ".into(), false),
                ("界".into(), false)
            ]
        );
        let spans = label_spans("a::界", &options, 6);
        assert_eq!(
            spans.iter().map(|s| s.0.as_str()).collect::<String>(),
            "a :: "
        );
        assert_eq!(parse_color("dark-grey"), Some(Color::DarkGrey));
        assert_eq!(
            parse_color("#aabbcc"),
            Some(Color::Rgb {
                r: 170,
                g: 187,
                b: 204
            })
        );
        assert_eq!(parse_color("240"), Some(Color::AnsiValue(240)));
        assert_eq!(parse_color("#xyzxyz"), None);
    }
    #[test]
    fn space_selects_second_or_does_nothing() {
        use crate::picker::{History, InputItem};
        let mut picker = Picker::new(
            vec![
                InputItem {
                    id: "one".into(),
                    name: "Alpha".into(),
                    selector: "Alpha".into(),
                },
                InputItem {
                    id: "two".into(),
                    name: "Beta".into(),
                    selector: "Beta".into(),
                },
            ],
            &History::default(),
        );
        picker.select_id("one", 1);
        picker.select_id("two", 2);
        assert_eq!(selection_key(&picker, ' '), Some(picker.items[1].key));
        let second = picker.items[1].key;
        let id = picker.items[1].id.clone();
        picker.select_id(&id, 3).unwrap();
        assert_eq!(selection_key(&picker, ' '), Some(picker.items[1].key));
        assert_ne!(selection_key(&picker, ' '), Some(second));
        picker.items.truncate(1);
        assert_eq!(selection_key(&picker, ' '), None);
        picker.items.clear();
        assert_eq!(selection_key(&picker, ' '), None);
    }

    #[test]
    fn clips_and_sanitizes() {
        assert_eq!(clipped("界a", 2), "界");
        assert_eq!(clipped("a\x1bb", 3), "a�b");
    }
}
