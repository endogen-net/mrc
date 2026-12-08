//! Input history persistence and navigation; independent of terminal event handling.
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};
use terminal_ui::editor::Editor;

#[derive(Serialize, Deserialize)]
struct Record {
    prompt: String,
}

/// Submitted nonempty input is recorded. File locks protect cooperating sessions.
#[derive(Default)]
pub struct History {
    entries: Vec<String>,
    path: Option<PathBuf>,
}
impl History {
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }
    pub fn load(path: PathBuf) -> io::Result<Self> {
        let mut history = Self {
            entries: Vec::new(),
            path: Some(path.clone()),
        };
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(history),
            Err(e) => return Err(e),
        };
        file.lock_shared()?;
        for line in BufReader::new(&file).lines() {
            let line = line?;
            // A damaged/interrupted record must not hide subsequent usable history.
            if let Ok(record) = serde_json::from_str::<Record>(&line) {
                history.entries.push(record.prompt);
            }
        }
        Ok(history)
    }
    pub fn record(&mut self, prompt: &str) -> io::Result<()> {
        if prompt.trim().is_empty() {
            return Ok(());
        }
        self.entries.push(prompt.to_owned());
        let Some(path) = &self.path else {
            return Ok(());
        };
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("history path has no parent"))?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        // Private on creation; a configured path must not chmod an existing user directory.
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(path)?;
        file.lock()?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        // Separate a partial last record left by an interrupted writer.
        if file.metadata()?.len() > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                file.write_all(b"\n")?;
            }
        }
        let mut record = serde_json::to_vec(&Record {
            prompt: prompt.to_owned(),
        })?;
        record.push(b'\n');
        file.write_all(&record)?;
        file.sync_data()
    }
}

/// Keeps the original editor, including cursor and atomic paste units, intact.
#[derive(Default)]
pub struct Browse {
    index: Option<usize>,
    draft: Option<Editor>,
}
impl Browse {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn move_by(
        &mut self,
        older: bool,
        history: &History,
        editor: &mut Editor,
        max_bytes: usize,
    ) -> bool {
        let next = if older {
            match self.index {
                Some(0) => return true,
                Some(i) => i - 1,
                None => match history.entries.len().checked_sub(1) {
                    Some(i) => i,
                    None => return true,
                },
            }
        } else {
            match self.index {
                None => return true,
                Some(i) => i + 1,
            }
        };
        if next == history.entries.len() {
            if let Some(draft) = self.draft.take() {
                *editor = draft;
            }
            self.index = None;
            return true;
        }
        let mut recalled = Editor::default();
        if !recalled.insert(&crate::input::safe(&history.entries[next]), max_bytes) {
            return false;
        }
        if self.index.is_none() {
            self.draft = Some(editor.clone());
        }
        self.index = Some(next);
        *editor = recalled;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configured_history_preserves_existing_parent_permissions() {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o750)).unwrap();
        History::load(dir.path().join("prompts.jsonl")).unwrap().record("hello").unwrap();
        assert_eq!(fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777, 0o750);
    }
    #[test]
    fn persistence_prompts_commands_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mrc/history.jsonl");
        let mut h = History::load(path.clone()).unwrap();
        h.record("hello\n世界").unwrap();
        h.record("/stats ctx").unwrap();
        h.record(" ").unwrap();
        assert_eq!(
            History::load(path.clone()).unwrap().entries,
            ["hello\n世界", "/stats ctx"]
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    #[test]
    fn browse_restores_draft_and_cursor() {
        let h = History {
            entries: vec!["first".into(), "second".into()],
            path: None,
        };
        let mut e = Editor::default();
        e.insert("draft", 100);
        e.left();
        let saved = e.clone();
        let mut b = Browse::default();
        assert!(b.move_by(true, &h, &mut e, 100));
        assert_eq!(e.expanded(), "second");
        b.move_by(true, &h, &mut e, 100);
        assert_eq!(e.expanded(), "first");
        b.move_by(false, &h, &mut e, 100);
        b.move_by(false, &h, &mut e, 100);
        assert_eq!(e, saved);
    }
    #[test]
    fn navigation_limits_are_non_destructive() {
        let mut e = Editor::default();
        e.insert("draft", 100);
        let saved = e.clone();
        let mut b = Browse::default();
        assert!(b.move_by(true, &History::default(), &mut e, 100));
        assert_eq!(e, saved);
        let h = History {
            entries: vec!["too long".into()],
            path: None,
        };
        assert!(!b.move_by(true, &h, &mut e, 2));
        assert_eq!(e, saved);
        assert!(b.move_by(false, &h, &mut e, 100));
        assert_eq!(e, saved);
    }
    #[test]
    fn history_does_not_follow_file_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, "private").unwrap();
        let path = dir.path().join("history.jsonl");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(History::load(path.clone()).is_err());
        let mut h = History {
            entries: Vec::new(),
            path: Some(path),
        };
        assert!(h.record("prompt").is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "private");
    }
    #[test]
    fn concurrent_append_and_partial_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.jsonl");
        fs::write(&path, "{broken").unwrap();
        std::thread::scope(|s| {
            for n in 0..8 {
                let path = path.clone();
                s.spawn(move || {
                    let mut h = History::load(path).unwrap();
                    h.record(&format!("prompt {n}")).unwrap();
                });
            }
        });
        assert_eq!(History::load(path).unwrap().entries.len(), 8);
    }
}
