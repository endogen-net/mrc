//! Bounded current-file acquisition and operation behavior. Disk is the sole source of truth.
use protocol::interfaces::tool_code::*;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, VecDeque},
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_SOURCE: usize = 32 * 1024 * 1024;
const MAX_CONTENT: usize = 256 * 1024;
fn omission(r: &mut CodeResult, p: &Path, reason: &str) {
    r.result_complete = false;
    if r.omissions.len() < 100 {
        r.omissions.push(Omission {
            path: p.to_str().map(str::to_owned),
            reason: reason.into(),
        });
    } else if r.omissions.len() == 100 {
        r.omissions.push(Omission {
            path: None,
            reason: "further_omissions_not_listed".into(),
        });
    }
}
fn resolve(cwd: &Path, p: &str) -> PathBuf {
    let p = Path::new(p);
    if p.is_absolute() {
        p.into()
    } else {
        cwd.join(p)
    }
}
fn read(path: &Path,context:&mrc_reporting::Context) -> Result<String, &'static str> {
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .map_err(|error|{native(context,path,"open_source",&error);"file_open_failed"})?;
    let meta = f.metadata().map_err(|error|{native(context,path,"inspect_source",&error);"metadata_failed"})?;
    if !meta.is_file() {
        return Err("not_regular_file");
    }
    if meta.len() > MAX_FILE as u64 {
        return Err("file_size_limit");
    }
    let mut bytes = Vec::new();
    (&mut f)
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error|{native(context,path,"read_source",&error);"file_read_failed"})?;
    if bytes.len() > MAX_FILE {
        return Err("file_size_limit");
    }
    String::from_utf8(bytes).map_err(|error|{let _=context.error("source_encoding_invalid","Source file is not UTF-8",serde_json::json!({"path":path,"native":{"message":error.utf8_error().to_string(),"valid_up_to":error.utf8_error().valid_up_to(),"error_len":error.utf8_error().error_len()}}).as_object().unwrap().clone(),None,false);"invalid_utf8"})
}
pub fn run(
    operation: Operation,
    cfg: &Config,
    stop: &dyn Fn() -> bool,
    context:&mrc_reporting::Context,
) -> crate::error::Result<CodeResult> {
    let cwd = Path::new(&cfg.cwd.0);
    let mut result = CodeResult {
        files: Vec::new(),
        omissions: Vec::new(),
        result_complete: true,
    };
    // An invalid configured cwd is never silently replaced by another directory.
    if !match fs::metadata(cwd){Ok(metadata)=>metadata.is_dir(),Err(error)=>{native(context,cwd,"inspect_working_directory",&error);false}} {
        omission(&mut result, cwd, "invalid_working_directory");
        return Ok(result);
    }
    let (roots, limit, search) = match &operation {
        Operation::Outline(a) => (vec![a.path.0.clone()], a.limit, false),
        Operation::Read(a) => (vec![a.path.0.clone()], 100, false),
        Operation::Find(a) => (a.paths.iter().map(|p| p.0.clone()).collect(), a.limit, true),
        _ => unreachable!(),
    };
    let mut pending: VecDeque<_> = roots.iter().map(|p| (resolve(cwd, p), 0)).collect();
    let mut seen = BTreeSet::new();
    let mut visited = 0;
    let mut parsed_files = 0;
    let mut total_bytes = 0;
    let mut remaining = limit;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut returned_bytes = 0;
    while let Some((path, depth)) = pending.pop_front() {
        if stop() {
            return Err(crate::error::Error::new(
                protocol::message::ErrorCode::Cancelled,
            ));
        }
        visited += 1;
        if visited > 20_000
            || parsed_files >= 128
            || total_bytes >= MAX_SOURCE
            || std::time::Instant::now() >= deadline
        {
            omission(&mut result, &path, "search_work_limit");
            break;
        }
        let metadata = match fs::symlink_metadata(&path) {
            Ok(v) => v,
            Err(error) => {
                native(context,&path,"inspect_source",&error);
                omission(&mut result, &path, "metadata_failed");
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            omission(&mut result, &path, "symlink_not_followed");
            continue;
        }
        let canonical = match fs::canonicalize(&path) {
            Ok(v) => v,
            Err(error) => {
                native(context,&path,"resolve_source",&error);
                omission(&mut result, &path, "path_resolution_failed");
                continue;
            }
        };
        if !seen.insert(canonical.clone()) {
            continue;
        }
        let Some(path_text) = canonical.to_str() else {
            omission(&mut result, &path, "non_utf8_path");
            continue;
        };
        if metadata.is_dir() && search {
            if depth >= 20 {
                omission(&mut result, &path, "depth_limit");
                continue;
            }
            let entries = match fs::read_dir(&canonical) {
                Ok(v) => v,
                Err(error) => {
                    native(context,&path,"read_source_directory",&error);
                    omission(&mut result, &path, "directory_read_failed");
                    continue;
                }
            };
            let mut children = Vec::new();
            for entry in entries {
                if stop() {
                    return Err(crate::error::Error::new(
                        protocol::message::ErrorCode::Cancelled,
                    ));
                }
                match entry {
                    Ok(e) => {
                        if children.len() + pending.len() + visited >= 20_000 {
                            omission(&mut result, &path, "entry_limit");
                            break;
                        }
                        if e.file_name() == ".git" || e.file_name() == "target" {
                            // Scope exclusion is explicit in discovery; do not skip an identically named source file.
                            if e.file_type().is_ok_and(|t| t.is_dir()) {
                                continue;
                            }
                        }
                        children.push(e.path());
                    }
                    Err(error) => {native(context,&path,"read_directory_entry",&error);omission(&mut result, &path, "directory_entry_failed")},
                }
            }
            children.sort();
            pending.extend(children.into_iter().map(|p| (p, depth + 1)));
            continue;
        }
        if canonical.extension().is_none_or(|s| s != "rs") {
            if depth == 0 {
                omission(&mut result, &path, "unsupported_language");
            }
            continue;
        }
        let source = match read(&canonical,context) {
            Ok(s) => s,
            Err(e) => {
                omission(&mut result, &path, e);
                continue;
            }
        };
        if total_bytes + source.len() > MAX_SOURCE {
            omission(&mut result, &path, "source_byte_limit");
            break;
        }
        total_bytes += source.len();
        parsed_files += 1;
        let parsed = match crate::syntax::parse(&source, stop) {
            Ok(v) => v,
            Err(e) => {
                if stop() {
                    return Err(crate::error::Error::new(
                        protocol::message::ErrorCode::Cancelled,
                    ));
                }
                omission(&mut result, &path, e);
                continue;
            }
        };
        let mut file = FileResult {
            path: path_text.into(),
            sha256: format!("{:x}", Sha256::digest(source.as_bytes())),
            bytes: source.len(),
            parse_has_error: parsed.has_error,
            extraction_complete: parsed.complete,
            declarations: Vec::new(),
            source: None,
            source_range: None,
            selection: "ok".into(),
        };
        if parsed.has_error || !parsed.complete {
            result.result_complete = false;
        }
        let indices = match &operation {
            Operation::Outline(a) => {
                if let Some(s) = &a.selector {
                    let selected = parsed.select(s);
                    if selected.len() == 1 {
                        parsed.outline(Some(selected[0]), a.depth)
                    } else {
                        file.selection = if selected.is_empty() {
                            "not_found"
                        } else {
                            "ambiguous"
                        }
                        .into();
                        selected
                    }
                } else {
                    parsed.outline(None, a.depth)
                }
            }
            Operation::Read(a) => {
                if a.expected_sha256
                    .as_ref()
                    .is_some_and(|h| h.0 != file.sha256)
                {
                    file.selection = "stale".into();
                    Vec::new()
                } else {
                    let selected = parsed.select(&a.selector);
                    if selected.len() == 1 {
                        let d = &parsed.items[selected[0]];
                        let start = if a.include_attached {
                            d.attached_start_byte
                        } else {
                            d.range.start_byte
                        };
                        file.source_range = Some(Range {
                            start_byte: start,
                            end_byte: d.range.end_byte,
                            start_line: source[..start].bytes().filter(|b| *b == b'\n').count() + 1,
                            end_line: d.range.end_line,
                        });
                        if d.range.end_byte - start > MAX_CONTENT {
                            file.selection = "item_too_large".into();
                        } else {
                            file.source = Some(source[start..d.range.end_byte].into());
                        }
                    } else {
                        file.selection = if selected.is_empty() {
                            "not_found"
                        } else {
                            "ambiguous"
                        }
                        .into();
                    }
                    selected
                }
            }
            Operation::Find(a) => parsed
                .items
                .iter()
                .enumerate()
                .filter(|(_, d)| {
                    (if a.substring {
                        d.name.contains(&a.name)
                    } else {
                        d.name == a.name
                    }) && a.kind.as_ref().is_none_or(|k| k == &d.kind)
                })
                .map(|(i, _)| i)
                .collect(),
            _ => unreachable!(),
        };
        if indices.len() > remaining {
            omission(&mut result, &path, "result_limit");
        }
        for i in indices.into_iter().take(remaining) {
            file.declarations.push(parsed.items[i].clone());
        }
        remaining -= file.declarations.len();
        if file.selection != "ok" {
            result.result_complete = false;
        }
        if !search
            || !file.declarations.is_empty()
            || file.parse_has_error
            || !file.extraction_complete
        {
            // Keep a strict aggregate content budget rather than relying only on declaration count.
            let size = serde_json::to_vec(&file).expect("file result").len();
            if returned_bytes + size > 1024 * 1024 {
                omission(&mut result, &path, "response_byte_limit");
                break;
            }
            returned_bytes += size;
            result.files.push(file);
        }
        if remaining == 0 && !pending.is_empty() {
            omission(&mut result, &path, "result_limit");
            break;
        }
    }
    Ok(result)
}

fn native(context:&mrc_reporting::Context,path:&Path,phase:&str,error:&std::io::Error){let mut facts=mrc_reporting::io_facts(error);facts.insert("path".into(),serde_json::json!(path));facts.insert("phase".into(),serde_json::json!(phase));let _=context.error("source_io_failed","Requested source could not be acquired",facts,None,false);}
