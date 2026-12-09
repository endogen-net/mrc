//! Reads and optimistic mutations. Atomic publication is per file, not a transaction.
use crate::error::{check, Error, Result};
use mrc_wire_files::tool_files::*;
use protocol::message::ErrorCode as Code;
use sha2::{Digest, Sha256};
use std::{fs::{self, File, Metadata, OpenOptions, Permissions}, io::{Read, Write},
    os::{fd::IntoRawFd, unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt}}, path::{Path, PathBuf}};

pub fn hash(text: &str) -> String { format!("{:x}", Sha256::digest(text.as_bytes())) }
pub fn path_text(path: &Path) -> Result<String> {
    let s = path.to_str().ok_or_else(|| Error::new(Code::InvalidRequest))?;
    // Resolved and discovered names are a fresh filesystem boundary.
    FilePath::try_from(s.to_owned()).map(|p| p.0).map_err(|_| Error::new(Code::InvalidRequest))
}
pub fn metadata(m: &Metadata) -> FileMeta {
    FileMeta { kind: if m.is_file() {FileKind::File} else if m.is_dir() {FileKind::Directory}
        else if m.file_type().is_symlink() {FileKind::Symlink} else {FileKind::Other},
        bytes: m.len(), mode: m.mode() & 0o7777, links: m.nlink(),
        modified_ms: m.mtime().saturating_mul(1000).saturating_add(m.mtime_nsec()/1_000_000) }
}
fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(),a.ino(),a.len(),a.mode(),a.nlink(),a.mtime(),a.mtime_nsec(),a.ctime(),a.ctime_nsec())
        == (b.dev(),b.ino(),b.len(),b.mode(),b.nlink(),b.mtime(),b.mtime_nsec(),b.ctime(),b.ctime_nsec())
}
fn writable(m: &Metadata) -> Result<()> {
    if !m.is_file() || m.nlink() != 1 || m.mode() & 0o7000 != 0 {
        return Err(Error::new(Code::UnsupportedFileType));
    }
    Ok(())
}
// Rust Drop cannot report a close error. Never retry close (the fd may have been reused).
fn close(f: File) -> Result<()> {
    if unsafe { libc::close(f.into_raw_fd()) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().into()) }
}
pub struct Captured { pub text: String, pub sha256: String, meta: Metadata }
pub struct Action { pub path: PathBuf, pub before: Option<Captured>, pub next: Option<String> }
impl Action {
    fn effect(&self) -> Effect {
        Effect { path: self.path.to_str().expect("admitted path").into(),
            operation: match (&self.before,&self.next) {(None,Some(_))=>EffectKind::Created,(Some(_),Some(_))=>EffectKind::Replaced,(Some(_),None)=>EffectKind::Deleted,_=>unreachable!("empty action")},
            previous_sha256: self.before.as_ref().map(|c| c.sha256.clone()),
            sha256: self.next.as_ref().map(|s| hash(s)), bytes: self.next.as_ref().map(String::len) }
    }
}
pub struct Filesystem<'a> { cwd: PathBuf, pub stop: &'a dyn Fn() -> bool }
impl<'a> Filesystem<'a> {
    pub fn new(config: &Config, stop: &'a dyn Fn() -> bool) -> Result<Self> {
        check(stop)?;
        let cwd = fs::canonicalize(&config.cwd.0).map_err(|e|Error::from(e).at(Path::new(&config.cwd.0),"canonicalize"))?;
        path_text(&cwd)?;
        if !fs::metadata(&cwd)?.is_dir() { return Err(Error::new(Code::UnsupportedFileType)); }
        Ok(Self { cwd, stop })
    }
    pub fn resolve(&self, path: &FilePath) -> Result<PathBuf> {
        resolve_path(&self.cwd, path, std::env::var_os("HOME").as_deref())
    }
    pub fn mutation_path(&self, path: &FilePath) -> Result<PathBuf> {
        if matches!(path.0.rsplit('/').next(),Some(""|"."|"..")) {return Err(Error::new(Code::UnsupportedFileType));}
        let p = self.resolve(path)?;
        let leaf = p.file_name().ok_or_else(|| Error::new(Code::UnsupportedFileType))?;
        // Existing parent is required. Resolve parent aliases before reserving patch targets.
        let parent = fs::canonicalize(p.parent().ok_or_else(|| Error::new(Code::InvalidRequest))?)?;
        let resolved = parent.join(leaf);
        path_text(&resolved)?;
        Ok(resolved)
    }
    pub fn capture(&self, path: &Path, mutation: bool, max: usize) -> Result<Captured> {
        self.capture_inner(path,mutation,mutation,max).map_err(|e|e.at(path,"read"))
    }
    pub fn capture_search(&self, path: &Path) -> Result<Captured> {
        self.capture_inner(path,false,true,MAX_SEARCH_FILE).map_err(|e|e.at(path,"search_read"))
    }
    fn capture_inner(&self, path: &Path, mutation: bool, no_follow: bool, max: usize) -> Result<Captured> {
        check(self.stop)?;
        let initial = if no_follow {fs::symlink_metadata(path)?} else {fs::metadata(path)?};
        if mutation { writable(&initial)?; }
        if !initial.is_file() { return Err(Error::new(Code::UnsupportedFileType)); }
        if initial.len() > max as u64 { return Err(Error::new(Code::Limit)); }
        let f = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | if no_follow {libc::O_NOFOLLOW} else {0}).open(path)?;
        let result = (|| {
            let opened = f.metadata()?;
            if !same(&initial, &opened) { return Err(Error::new(Code::FileChanged)); }
            let mut bytes = Vec::with_capacity(opened.len() as usize);
            let mut reader = &f;
            let mut chunk = [0u8; 65536];
            loop {
                check(self.stop)?;
                let n = match reader.read(&mut chunk) {Err(e) if e.kind()==std::io::ErrorKind::Interrupted=>continue, r=>r?};
                if n == 0 { break; }
                if bytes.len() + n > max { return Err(Error::new(Code::Limit)); }
                bytes.extend_from_slice(&chunk[..n]);
            }
            let current = if no_follow {fs::symlink_metadata(path)?} else {fs::metadata(path)?};
            if !same(&opened, &f.metadata()?) || !same(&opened, &current) { return Err(Error::new(Code::FileChanged)); }
            let text = String::from_utf8(bytes).map_err(|_| Error::new(Code::InvalidText))?;
            Ok(Captured { sha256: hash(&text), text, meta: opened })
        })();
        match (result,close(f)) {
            (Err(primary),Err(mut cleanup))=>{cleanup.prior.push(primary);Err(cleanup)},
            (Err(error),_)|(_,Err(error))=>Err(error),(Ok(value),Ok(()))=>Ok(value),
        }
    }
    pub fn absent(&self, path: &Path) -> Result<()> {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind()==std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()), Ok(_) => Err(Error::new(Code::FileExists)),
        }
    }
    pub fn expected(&self, old: &Captured, expected: Option<&Hash>) -> Result<()> {
        if expected.is_some_and(|h| h.0 != old.sha256) { Err(Error::new(Code::FileChanged)) } else { Ok(()) }
    }
    pub fn read(&self, a: ReadInput) -> Result<ReadResult> {
        let p = self.resolve(&a.path)?;
        let old = self.capture(&p, false, MAX_FILE)?;
        let lines: Vec<_> = old.text.split_inclusive('\n').collect();
        let mut content = String::new();
        let mut count = 0;
        for line in lines.iter().skip(a.offset-1).take(a.limit) {
            if content.len()+line.len()>MAX_READ_BYTES {
                if count==0 { return Err(Error::new(Code::OutputLimit)); }
                break;
            }
            content.push_str(line); count+=1;
        }
        let eof = a.offset-1+count >= lines.len();
        Ok(ReadResult { path:path_text(&p)?, sha256:old.sha256, bytes:old.text.len(), content,
            total_lines:lines.len(), offset:a.offset, lines_returned:count, eof, next_offset:(!eof).then_some(a.offset+count) })
    }
    pub fn read_tail(&self, a: TailInput) -> Result<TailResult> {
        use std::io::{Seek, SeekFrom};
        check(self.stop)?;
        let path = self.resolve(&a.path)?;
        let initial = fs::metadata(&path)?;
        if !initial.is_file() {return Err(Error::new(Code::UnsupportedFileType));}
        let mut file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&path)?;
        let result = (|| {
            let opened = file.metadata()?;
            if !same(&initial, &opened) {return Err(Error::new(Code::FileChanged));}
            let size = opened.len();
            let window_start = size.saturating_sub(a.max_bytes as u64);
            let read_start = window_start.saturating_sub(3);
            file.seek(SeekFrom::Start(read_start))?;
            let mut bytes = vec![0; (size - read_start) as usize];
            file.read_exact(&mut bytes)?;
            check(self.stop)?;
            if !same(&opened, &file.metadata()?) || !same(&opened, &fs::metadata(&path)?) {
                return Err(Error::new(Code::FileChanged));
            }
            let mut begin = (window_start - read_start) as usize;
            let mut partial = window_start > 0 && bytes[begin - 1] != b'\n';
            // The byte window can begin inside a valid UTF-8 scalar. Never repair other invalid text.
            if begin < bytes.len() && bytes[begin] & 0xc0 == 0x80 {
                let mut lead = begin;
                while lead > 0 && bytes[lead] & 0xc0 == 0x80 {lead -= 1;}
                let boundary = begin;
                while begin < bytes.len() && bytes[begin] & 0xc0 == 0x80 && begin - boundary < 3 {begin += 1;}
                let split = std::str::from_utf8(&bytes[lead..begin]).map_err(|_| Error::new(Code::InvalidText))?;
                if split.chars().count() != 1 {return Err(Error::new(Code::InvalidText));}
            }
            let text = std::str::from_utf8(&bytes[begin..]).map_err(|_| Error::new(Code::InvalidText))?;
            let lines: Vec<_> = text.split_inclusive('\n').collect();
            let removed = lines.len().saturating_sub(a.limit);
            let line_bytes: usize = lines[..removed].iter().map(|s| s.len()).sum();
            begin += line_bytes;
            if removed > 0 {partial = false;}
            if begin == bytes.len() {partial = false;}
            Ok(TailResult {
                path: path_text(&path)?, content: text[line_bytes..].to_owned(),
                observed_file_bytes: size, start_byte: read_start + begin as u64, end_byte: size,
                lines_returned: lines.len() - removed,
                prefix_omitted: read_start + begin as u64 > 0, leading_line_partial: partial,
            })
        })();
        close(file)?;
        result
    }
    pub fn write(&self, a: WriteInput) -> Result<MutationResult> {
        let path = self.mutation_path(&a.path)?;
        let before = match a.mode {
            WriteMode::Create => {self.absent(&path)?; None},
            WriteMode::Replace => {let old=self.capture(&path,true,MAX_FILE)?;self.expected(&old,a.expected_sha256.as_ref())?;Some(old)},
        };
        if before.as_ref().is_some_and(|c| c.text==a.content) {
            return Ok(MutationResult { unchanged:vec![path_text(&path)?], ..Default::default() });
        }
        self.commit(vec![Action { path,before,next:Some(a.content) }])
    }
    pub fn edit(&self, a: EditInput) -> Result<MutationResult> {
        let path=self.mutation_path(&a.path)?;
        let before=self.capture(&path,true,MAX_FILE)?;
        self.expected(&before,a.expected_sha256.as_ref())?;
        // Count overlapping matches; str::match_indices alone skips overlaps.
        let mut matches=before.text.char_indices().filter_map(|(i,_)| before.text[i..].starts_with(&a.old_text).then_some(i));
        let at=matches.next().ok_or_else(||Error::new(Code::EditNotFound))?;
        if matches.next().is_some() {return Err(Error::new(Code::EditAmbiguous));}
        let size=before.text.len()-a.old_text.len()+a.new_text.len();
        if size>MAX_FILE {return Err(Error::new(Code::Limit));}
        let next=format!("{}{}{}",&before.text[..at],a.new_text,&before.text[at+a.old_text.len()..]);
        if next==before.text {return Ok(MutationResult {unchanged:vec![path_text(&path)?],..Default::default()});}
        self.commit(vec![Action {path,before:Some(before),next:Some(next)}])
    }
    fn recheck(&self, a: &Action) -> Result<()> {
        match &a.before {
            None=>self.absent(&a.path),
            Some(before)=>{
                let current=self.capture(&a.path,true,MAX_FILE)?;
                if same(&before.meta,&current.meta) && before.sha256==current.sha256 {Ok(())} else {Err(Error::new(Code::FileChanged))}
            },
        }
    }
    pub fn commit(&self, actions: Vec<Action>) -> Result<MutationResult> {
        let mut receipt=MutationResult {unapplied:actions.iter().map(Action::effect).collect(),..Default::default()};
        let mut stages:Vec<Option<PathBuf>>=vec![None;actions.len()];
        let run=(|| {
            // All inputs and destinations are checked before any stage or publication.
            for a in &actions {check(self.stop)?;self.recheck(a)?;}
            for (i,a) in actions.iter().enumerate() {
                if let Some(text)=&a.next {
                    check(self.stop)?;
                    let parent=a.path.parent().expect("resolved parent");
                    let stage=parent.join(format!(".mrc-files-{}.tmp",uuid::Uuid::new_v4()));
                    let mut f=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&stage)?;
                    stages[i]=Some(stage);
                    let written: Result<()>=(|| {
                        for bytes in text.as_bytes().chunks(65536) {check(self.stop)?;f.write_all(bytes)?;}
                        // Verify while the owned stage is still readable (before applying umask/mode).
                        let staged=self.capture(stages[i].as_ref().unwrap(),false,MAX_FILE)?;
                        if staged.sha256!=hash(text) {return Err(Error::new(Code::FileChanged));}
                        let mode=match &a.before {
                            Some(old)=>old.meta.mode()&0o777,
                            None=>{ // Entry is single threaded; no background workers.
                                let mask=unsafe {libc::umask(0)}; unsafe {libc::umask(mask)}; 0o666 & !mask
                            },
                        };
                        f.set_permissions(Permissions::from_mode(mode))?;
                        f.sync_all()?;
                        Ok(())
                    })();
                    let closed=close(f);
                    match (written,closed) {
                        (Err(primary),Err(mut cleanup))=>{cleanup.prior.push(primary);return Err(cleanup.at(&a.path,"stage_close"));},
                        (Err(error),_)|(_,Err(error))=>return Err(error.at(&a.path,"stage_write")),_=>{},
                    }
                }
            }
            for (i,a) in actions.iter().enumerate() {
                check(self.stop)?;
                self.recheck(a)?;
                match (&a.before,&a.next) {
                    (None,Some(_))=>fs::hard_link(stages[i].as_ref().unwrap(),&a.path)?,
                    (Some(_),Some(_))=>{fs::rename(stages[i].as_ref().unwrap(),&a.path)?;stages[i]=None;},
                    (Some(_),None)=>fs::remove_file(&a.path)?,
                    _=>unreachable!("empty action"),
                }
                receipt.applied.push(receipt.unapplied.remove(0));
                if let Err(native)=sync_parent(&a.path) {
                    receipt.durability_unconfirmed.push(path_text(&a.path)?);
                    let mut e=Error::new(Code::FilesystemDurabilityUncertain).native(native).at(&a.path,"parent_sync");e.uncertain=true;return Err(e);
                }
            }
            Ok(())
        })();
        // Cleanup never rolls back visible writes or removes a destination.
        let mut cleanup_errors=Vec::new();
        for p in stages.into_iter().flatten() {
            if let Err(native)=fs::remove_file(&p).and_then(|_|sync_parent(&p)) {
                receipt.cleanup_pending.push(p.to_string_lossy().into_owned());
                cleanup_errors.push(Error::from(native).at(&p,"stage_cleanup"));
            }
        }
        if !cleanup_errors.is_empty() {
            let mut error=Error::new(Code::CleanupFailed);error.uncertain=true;error.effects=receipt;
            if let Err(primary)=run{error.prior.push(primary);}error.prior.extend(cleanup_errors);return Err(error);
        }
        match run {Ok(())=>Ok(receipt),Err(mut e)=>{e.effects=receipt;Err(e)}}
    }
}
// Only the current execution account's home shorthand is expanded, not shell syntax.
fn resolve_path(cwd: &Path, path: &FilePath, home: Option<&std::ffi::OsStr>) -> Result<PathBuf> {
    let p = if path.0 == "~" || path.0.starts_with("~/") {
        let invalid_home = || {
            let mut error = Error::new(Code::InvalidRequest).at(Path::new(&path.0), "expand_home");
            error.facts.insert("reason".into(), "HOME must be a valid absolute filesystem path on the execution host".into());
            error
        };
        let home = Path::new(home.ok_or_else(invalid_home)?);
        if !home.is_absolute() { return Err(invalid_home()); }
        path_text(home).map_err(|_| invalid_home())?;
        // Repeated separators after ~/ must not turn the suffix into an absolute path.
        home.join(path.0.strip_prefix("~/").unwrap_or("").trim_start_matches('/'))
    } else {
        cwd.join(&path.0)
    };
    path_text(&p)?;
    Ok(p)
}

#[cfg(test)]
mod home_tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn home_shorthand_is_explicit_and_preserves_other_paths() {
        let resolve = |path: &str| resolve_path(Path::new("/work"), &FilePath(path.into()), Some(OsStr::new("/home/demo"))).unwrap();
        for path in ["~", "~/", "~//"] { assert_eq!(resolve(path), Path::new("/home/demo")); }
        assert_eq!(resolve("~/.config/"), Path::new("/home/demo/.config"));
        assert_eq!(resolve("~//.config"), Path::new("/home/demo/.config"));
        for path in ["relative", "~other/file", "./~/file", "$HOME/file"] {
            assert_eq!(resolve(path), Path::new("/work").join(path));
        }
        assert_eq!(resolve("/absolute/~"), Path::new("/absolute/~"));
    }

    #[test]
    fn invalid_home_never_falls_back_to_cwd() {
        for home in [None, Some(OsStr::new("")), Some(OsStr::new("relative")), Some(OsStr::new("/bad\npath"))] {
            let error = resolve_path(Path::new("/work"), &FilePath("~/file".into()), home).unwrap_err();
            assert_eq!(error.code, Code::InvalidRequest);
            assert_eq!(error.facts["phase"], "expand_home");
            assert_eq!(resolve_path(Path::new("/work"), &FilePath("file".into()), home).unwrap(), Path::new("/work/file"));
        }
    }
}

fn sync_parent(p: &Path) -> std::io::Result<()> {
    let f=File::open(p.parent().expect("resolved parent"))?;
    let result=f.sync_all();
    let closed=unsafe {libc::close(f.into_raw_fd())};
    result?;
    if closed==0 {Ok(())} else {Err(std::io::Error::last_os_error())}
}
