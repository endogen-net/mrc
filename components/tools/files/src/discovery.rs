//! Bounded, explicit filesystem discovery. Directory symlinks are never traversed.
use crate::{error::{check, Error, Result}, filesystem::{Filesystem, metadata, path_text}};
use mrc_wire_files::tool_files::*;
use protocol::message::ErrorCode as Code;
use std::{fs, path::{Path, PathBuf}};

fn skip(scan: &mut Scan, reason: &str) {*scan.skipped.entry(reason.into()).or_default()+=1;}
fn entry(path: PathBuf, root: &Path, meta: std::fs::Metadata) -> Result<Entry> {
    Ok(Entry {relative_path:path_text(path.strip_prefix(root).expect("walk descendant"))?,path:path_text(&path)?,metadata:metadata(&meta)})
}
fn walk(fs: &Filesystem<'_>, root: &Path, depth: usize, hidden: bool, exclude: &[Glob], scan: &mut Scan,
    mut visit: impl FnMut(Entry, &mut Scan)->Result<bool>) -> Result<()> {
    if !fs::symlink_metadata(root)?.is_dir() {return Err(Error::new(Code::UnsupportedFileType));}
    let mut stack=vec![(root.to_owned(),0)];
    while let Some((dir,level))=stack.pop() {
        check(fs.stop)?;
        let reader=match std::fs::read_dir(&dir) {
            Ok(r)=>r,Err(e) if dir==root=>return Err(e.into()),Err(_)=>{skip(scan,"directory_unreadable");continue;},
        };
        let mut names=Vec::new();
        for item in reader {
            check(fs.stop)?;
            if scan.visited==MAX_VISITS {scan.truncated=true;break;}
            scan.visited+=1;
            match item {Ok(e)=>names.push(e.path()),Err(_)=>skip(scan,"entry_unreadable")}
        }
        names.sort();
        let mut children=Vec::new();
        for p in names {
            check(fs.stop)?;
            let Some(name)=p.file_name().and_then(|s|s.to_str()) else {skip(scan,"unrepresentable_path");continue;};
            if !hidden && name.starts_with('.') {skip(scan,"hidden");continue;}
            let meta=match std::fs::symlink_metadata(&p) {Ok(m)=>m,Err(_)=>{skip(scan,"metadata_unavailable");continue;}};
            let is_dir=meta.is_dir();
            let e=match entry(p.clone(),root,meta) {Ok(e)=>e,Err(_)=>{skip(scan,"unrepresentable_path");continue;}};
            // Match the directory itself or its slash-terminated prefix, so
            // both `target` and `**/target/**` prune before read_dir is called.
            if is_dir && exclude.iter().any(|g| g.matches(&e.relative_path) || g.matches(&format!("{}/",e.relative_path))) {
                skip(scan,"excluded_directory");continue;
            }
            if !visit(e,scan)? {scan.truncated=true;return Ok(());}
            if is_dir {
                if level<depth {children.push((p,level+1));}
                else {skip(scan,"depth_limit");scan.truncated=true;}
            }
        }
        if scan.visited==MAX_VISITS && (!stack.is_empty()||!children.is_empty()) {scan.truncated=true;break;}
        stack.extend(children.into_iter().rev());
    }
    Ok(())
}

#[derive(Debug)]
enum Token { Literal(char), One, Star, Recursive, DirectoryPrefix }
pub struct Glob { tokens: Vec<Token>, basename: bool }
impl Glob {
    pub fn new(pattern: &str) -> Self {
        let mut chars=pattern.chars().peekable();
        let mut tokens=Vec::new();
        while let Some(c)=chars.next() {
            tokens.push(match c {
                '?' => Token::One,
                '*' if chars.peek()==Some(&'*') => {
                    chars.next();
                    if chars.peek()==Some(&'/') {chars.next();Token::DirectoryPrefix} else {Token::Recursive}
                },
                '*' => Token::Star,
                c => Token::Literal(c),
            });
        }
        Self {tokens,basename:!pattern.contains('/')}
    }
    pub fn matches(&self, path: &str) -> bool {
        let name=if self.basename {path.rsplit('/').next().unwrap()} else {path};
        let chars:Vec<_>=name.chars().collect();
        let mut previous=vec![false;chars.len()+1];previous[0]=true;
        for token in &self.tokens {
            let mut next=vec![false;chars.len()+1];
            match token {
                Token::Literal(c)=>{for i in 1..=chars.len() {next[i]=previous[i-1]&&chars[i-1]==*c;}},
                Token::One=>{for i in 1..=chars.len() {next[i]=previous[i-1]&&chars[i-1]!='/';}},
                Token::Star|Token::Recursive=>{
                    next[0]=previous[0];
                    for i in 1..=chars.len() {next[i]=previous[i]||(next[i-1]&&(matches!(token,Token::Recursive)||chars[i-1]!='/'));}
                },
                Token::DirectoryPrefix=>{
                    let mut reached=false;
                    for i in 0..=chars.len() {
                        next[i]=previous[i]||(reached&&i>0&&chars[i-1]=='/');
                        reached|=previous[i];
                    }
                },
            }
            previous=next;
        }
        previous[chars.len()]
    }
}
// Both views describe exactly the same walk, including any omissions.
fn listing(root: &Path, entries: Vec<Entry>, scan: Scan, detailed: bool) -> Result<Listing> {
    let entries = if detailed {
        ListingEntries::Detailed(entries)
    } else {
        ListingEntries::Compact(entries.into_iter().map(|e| CompactEntry {
            relative_path: e.relative_path,
            kind: e.metadata.kind,
        }).collect())
    };
    Ok(Listing {root: path_text(root)?, entries, scan})
}
pub fn list(fs: &Filesystem<'_>, a: ListInput) -> Result<Listing> {
    let root=fs.resolve(&a.path)?;
    let mut entries=Vec::new();let mut scan=Scan::default();
    walk(fs,&root,a.depth,a.include_hidden,&[],&mut scan,|e,_|{
        if entries.len()==a.limit {return Ok(false);}
        entries.push(e);Ok(true)
    })?;
    listing(&root,entries,scan,a.detailed)
}
pub fn find(fs: &Filesystem<'_>, a: FindInput) -> Result<Listing> {
    let root=fs.resolve(&a.path)?;
    let glob=Glob::new(&a.pattern);
    let mut entries=Vec::new();let mut scan=Scan::default();
    walk(fs,&root,MAX_DEPTH,a.include_hidden,&[],&mut scan,|e,_|{
        if (!matches!(e.metadata.kind,FileKind::Directory)||a.include_directories)&&glob.matches(&e.relative_path) {
            if entries.len()==a.limit {return Ok(false);}
            entries.push(e);
        }
        Ok(true)
    })?;
    listing(&root,entries,scan,a.detailed)
}
fn excerpt(line: &str) -> (String,bool) {
    let mut end=line.len().min(MAX_SEARCH_LINE);
    while !line.is_char_boundary(end) {end-=1;}
    (line[..end].to_owned(),end<line.len())
}
// Full lowercase mapping, with byte boundaries mapped back to original scalar columns.
// This is Unicode lowercase matching, not normalization or full Unicode case folding.
fn lower_with_columns(s: &str) -> (String,Vec<(usize,usize)>) {
    let mut lower=String::new();let mut columns=Vec::new();
    for (column,c) in s.chars().enumerate() {
        for c in c.to_lowercase() {columns.push((lower.len(),column+1));lower.push(c);}
    }
    (lower,columns)
}
pub fn search(fs: &Filesystem<'_>, a: SearchInput, regex: Option<regex::Regex>) -> Result<SearchResult> {
    let selected: Vec<_> = a.path.iter().chain(&a.paths).collect();
    let roots: Vec<_> = selected.iter().map(|p| fs.resolve(p)).collect::<Result<_>>()?;
    // Validate every root before producing a partial search of an invalid scope.
    for root in &roots {
        let meta = std::fs::symlink_metadata(root)?;
        if !meta.is_file() && !meta.is_dir() {return Err(Error::new(Code::UnsupportedFileType));}
    }
    let include: Vec<_> = a.include.iter().map(|s| Glob::new(s)).collect();
    let exclude: Vec<_> = a.exclude.iter().map(|s| Glob::new(s)).collect();
    let query = if a.case_sensitive {a.query.clone()} else {a.query.to_lowercase()};
    let mut matches = Vec::new();
    let mut files = Vec::new();
    let mut context = Vec::<ContextRegion>::new();
    let mut context_bytes = 0;
    let mut scan = Scan::default();
    let mut files_searched = 0;
    let mut seen = std::collections::HashSet::new();
    let match_stopped = std::cell::Cell::new(false);
    let mut search_one = |e: Entry, scan: &mut Scan| -> Result<bool> {
        if !matches!(e.metadata.kind, FileKind::File) {
            if !matches!(e.metadata.kind, FileKind::Directory) {skip(scan, "non_regular");}
            return Ok(true);
        }
        if (!include.is_empty() && !include.iter().any(|g| g.matches(&e.relative_path)))
            || exclude.iter().any(|g| g.matches(&e.relative_path)) {
            skip(scan, "filtered"); return Ok(true);
        }
        let canonical = match std::fs::canonicalize(&e.path) {
            Ok(p) => p, Err(_) => {skip(scan, "file_unreadable"); return Ok(true);}
        };
        if !seen.insert(canonical) {return Ok(true);}
        let old = match fs.capture_search(Path::new(&e.path)) {
            Ok(c) => c, Err(err) => {
                if err.code == Code::Cancelled {return Err(err);}
                let reason = match err.code {
                    Code::Limit => "file_too_large", Code::InvalidText => "invalid_utf8",
                    Code::FileChanged => "file_changed", _ => "file_unreadable",
                };
                skip(scan, reason); return Ok(true);
            }
        };
        if old.text.contains('\0') {skip(scan, "binary"); return Ok(true);}
        files_searched += 1;
        let lines: Vec<_> = old.text.split_inclusive('\n')
            .map(|s| s.strip_suffix('\n').unwrap_or(s))
            .map(|s| s.strip_suffix('\r').unwrap_or(s)).collect();
        let mut regions = Vec::<(usize, usize)>::new();
        let mut complete = true;
        'lines: for (line_index, line) in lines.iter().enumerate() {
            check(fs.stop)?;
            let (lower, columns) = if a.case_sensitive || regex.is_some() {
                (String::new(), Vec::new())
            } else {lower_with_columns(line)};
            let text: &str = if a.case_sensitive {line} else {&lower};
            let indices: Box<dyn Iterator<Item = usize> + '_> = if let Some(re) = &regex {
                Box::new(re.find_iter(line).map(|m| m.start()))
            } else {Box::new(text.match_indices(&query).map(|(i, _)| i))};
            for index in indices {
                if matches!(a.result_mode, SearchResultMode::Files) {
                    if files.len() == a.limit {match_stopped.set(true); complete = false; break 'lines;}
                    files.push(e.path.clone());
                    break 'lines;
                }
                if matches.len() == a.limit {match_stopped.set(true); complete = false; break 'lines;}
                let column = if a.case_sensitive || regex.is_some() {
                    line[..index].chars().count() + 1
                } else {columns[columns.binary_search_by_key(&index, |(i, _)| *i)
                    .expect("UTF-8 match boundary")].1};
                let (line_text, line_truncated) = excerpt(line);
                matches.push(Match {path: e.path.clone(), line: line_index + 1, column, line_text, line_truncated});
                if a.before_context != 0 || a.after_context != 0 {
                    let start = line_index.saturating_sub(a.before_context);
                    let end = (line_index + 1 + a.after_context).min(lines.len());
                    if let Some(last) = regions.last_mut().filter(|last| start <= last.1) {
                        last.1 = end.max(last.1);
                    } else {regions.push((start, end));}
                }
            }
        }
        for (start, end) in regions {
            let mut region = ContextRegion {path: e.path.clone(), start_line: start + 1, lines: Vec::new()};
            for line in &lines[start..end] {
                let (text, truncated) = excerpt(line);
                // Include record overhead in the budget, including empty lines.
                if context_bytes + text.len() + 64 > MAX_SEARCH_CONTEXT_BYTES {
                    scan.truncated = true; skip(scan, "context_output_limit"); break;
                }
                context_bytes += text.len() + 64;
                region.lines.push(ContextLine {text, truncated});
            }
            if !region.lines.is_empty() {context.push(region);}
        }
        Ok(complete)
    };
    for root in &roots {
        check(fs.stop)?;
        if scan.visited == MAX_VISITS {scan.truncated = true; break;}
        let meta = std::fs::symlink_metadata(root)?;
        if meta.is_file() {
            let relative_path = path_text(Path::new(root.file_name().expect("file basename")))?;
            let e = Entry {path: path_text(root)?, relative_path, metadata: metadata(&meta)};
            scan.visited += 1;
            if !search_one(e, &mut scan)? {scan.truncated = true; break;}
        } else {
            walk(fs, root, MAX_DEPTH, a.include_hidden, &exclude, &mut scan, &mut search_one)?;
            // A match-limit stop must not resume at another root.
            if match_stopped.get() {break;}
        }
    }
    Ok(SearchResult {roots: roots.iter().map(|p| path_text(p)).collect::<Result<_>>()?, matches, files, context, files_searched, scan})
}
pub fn info(fs: &Filesystem<'_>, a: InfoInput) -> Result<InfoResult> {
    check(fs.stop)?;
    let path=fs.resolve(&a.path)?;
    let meta=std::fs::symlink_metadata(&path)?;
    let mut result=InfoResult{path:path_text(&path)?,metadata:metadata(&meta),symlink_target:None,target:None,target_error:None};
    if meta.file_type().is_symlink() {
        result.symlink_target=Some(path_text(&std::fs::read_link(&path)?)?);
        if a.follow_symlinks {
            match std::fs::metadata(&path) {Ok(m)=>result.target=Some(metadata(&m)),Err(e)=>result.target_error=Some(Error::from(e).code)}
        }
    }
    Ok(result)
}
