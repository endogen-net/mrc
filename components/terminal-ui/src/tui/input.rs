//! Shared menu navigation and end-of-value text entry.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
#[derive(Debug, PartialEq, Eq)]
pub enum Key { Down, Up, Open, Back, Quit, Suspend, Toggle, Other }
pub fn key(k: KeyEvent) -> Key {
    if k.kind == KeyEventKind::Release { return Key::Other; }
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        return match k.code { KeyCode::Char('c') => Key::Quit, KeyCode::Char('z') => Key::Suspend, _ => Key::Other };
    }
    match k.code {
        KeyCode::Char('j') | KeyCode::Down => Key::Down,
        KeyCode::Char('k') | KeyCode::Up => Key::Up,
        KeyCode::Char('l') | KeyCode::Enter | KeyCode::Right => Key::Open,
        KeyCode::Char('h') | KeyCode::Esc | KeyCode::Left => Key::Back,
        KeyCode::Char(' ') => Key::Toggle,
        KeyCode::Char('q') => Key::Quit, _ => Key::Other,
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Edit { Continue, Accept, Cancel }
pub fn edit(value: &mut String, k: KeyEvent, max_bytes: usize) -> Edit {
    if k.kind == KeyEventKind::Release { return Edit::Continue; }
    match k.code {
        KeyCode::Esc => return Edit::Cancel,
        KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return Edit::Cancel,
        KeyCode::Enter => return Edit::Accept,
        KeyCode::Backspace => { value.pop(); },
        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) && !c.is_control() && value.len() + c.len_utf8() <= max_bytes => value.push(c),
        _ => {},
    }
    Edit::Continue
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn input_contract() {
        assert_eq!(key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)), Key::Down);
        assert_eq!(key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), Key::Open);
        let mut v = "界".to_string();
        assert_eq!(edit(&mut v, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), 10), Edit::Cancel);
        assert_eq!(edit(&mut v, KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL), 10), Edit::Cancel);
        edit(&mut v, KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE), 10);
        assert!(v.is_empty());
    }
}
