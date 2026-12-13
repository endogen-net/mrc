//! Fixed Git argument construction and decoding of bounded machine output.
use mrc_wire_files::tool_git::*;
use protocol::message::ErrorCode as Code;
use crate::process::{self, Error, Result};
use base64::Engine;
pub fn bytes(value: &[u8]) -> Bytes {
    match std::str::from_utf8(value) {Ok(s) => Bytes::Text(s.into()), Err(_) => Bytes::Encoded {
        base64:base64::engine::general_purpose::STANDARD.encode(value)}}
}
fn strings(values: &[&str]) -> Vec<String> {values.iter().map(|s| (*s).into()).collect()}
fn select(args: &mut Vec<String>, paths: &[String]) {args.push("--".into()); args.extend_from_slice(paths);}
pub fn run(operation: Operation, cfg: &Config, stop: &dyn Fn() -> bool,context:&mrc_reporting::Context) -> Result<serde_json::Value> {
    let mut args;
    match &operation {
        Operation::Status(a) => {args = strings(&["status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignore-submodules=all"]); select(&mut args, &a.paths);},
        Operation::Diff(a) => {
            args = strings(&["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames", "--ignore-submodules=all"]);
            match a.mode {
                DiffMode::Patch => args.extend(strings(&["--patch"])),
                DiffMode::Summary => args.extend(strings(&["--numstat", "-z"])),
                DiffMode::WhitespaceCheck => args.extend(strings(&["--check"])),
            }
            if matches!(a.scope, DiffScope::Staged) {args.push("--cached".into());}
            if let Some(base) = &a.base {args.push(base.clone());}
            if let Some(head) = &a.head {args.push(head.clone());}
            select(&mut args, &a.paths);
        },
        Operation::Log(a) => {
            // Format consists of five NUL-terminated fields per commit. -z also terminates records.
            args = strings(&["log", "-z", "--no-color", "--no-show-signature", "--no-use-mailmap",
                "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--end-of-options"]);
            args.insert(1, format!("-{}", a.limit + 1));
            if let Some(revision) = &a.revision {args.push(revision.clone());}
            select(&mut args, &a.paths);
        },
        _ => unreachable!("admitted Git query"),
    }
    // Older Git versions do not honor GIT_NO_LAZY_FETCH. Refuse promisor repositories
    // before an object-reading command can trigger an implicit fetch.
    let probe = process::run(cfg, &strings(&["config", "--local", "--includes", "--get-regexp",
        r"^(extensions\.partialclone|remote\..*\.promisor)$"]), stop)?;
    if probe.exit == 0 {
        return Ok(serde_json::to_value(OperationErrorResult {
            is_error:true, error:protocol::tools::OperationError {code:Code::InvalidRequest,
                message:"Partial-clone/promisor repositories are not supported by this read-only tool; implicit object fetching is not allowed.".into()},
            stderr:None,
        }).expect("partial clone rejection"));
    }
    if probe.exit!=1 {
        let _=context.error("git_probe_failed","Git repository probe did not complete",serde_json::json!({"phase":"promisor_probe","executable":cfg.git_binary,"cwd":cfg.cwd.0,"exit_code":probe.exit,"stdout":bytes(&probe.stdout),"stderr":bytes(&probe.stderr)}).as_object().unwrap().clone(),None,false);
        return Ok(serde_json::to_value(OperationErrorResult{is_error:true,error:protocol::tools::OperationError{code:Code::DependencySessionFailed,message:format!("Git rejected the repository probe (exit {}). No mutation operation was requested.",probe.exit)},stderr:Some(bytes(&probe.stderr))}).expect("Git probe rejection"));
    }
    let captured = process::run(cfg, &args, stop)?;
    let whitespace = matches!(&operation, Operation::Diff(DiffInput {mode:DiffMode::WhitespaceCheck,..}));
    if captured.exit != 0 && !(whitespace && captured.exit == 2) {
        let _=context.error("git_query_failed","Git rejected the requested query",serde_json::json!({"executable":cfg.git_binary,"cwd":cfg.cwd.0,"arguments":args,"exit_code":captured.exit,"stdout":bytes(&captured.stdout),"stderr":bytes(&captured.stderr)}).as_object().unwrap().clone(),None,false);
        return Ok(serde_json::to_value(OperationErrorResult {
            is_error:true, error:protocol::tools::OperationError {code:Code::DependencySessionFailed,
                message:format!("Git rejected the query (exit {}). No mutation operation was requested.", captured.exit)},
            stderr:Some(bytes(&captured.stderr)),
        }).expect("Git rejection"));
    }
    let data_result = (|| {Ok(match operation {
        Operation::Status(a) => status(&captured.stdout, a.limit)?,
        Operation::Diff(a) => match a.mode {
            DiffMode::Patch => Data::Patch {content:bytes(&captured.stdout)},
            DiffMode::WhitespaceCheck => Data::WhitespaceCheck {findings:captured.exit == 2, content:bytes(&captured.stdout)},
            DiffMode::Summary => summary(&captured.stdout)?,
        },
        Operation::Log(a) => log(&captured.stdout, a.limit)?,
        _ => unreachable!(),
    })})();
    let data=data_result.map_err(|mut error:Error|{error.facts.extend(serde_json::json!({"phase":"decode_git_result","arguments":args,"cwd":cfg.cwd.0,"stdout":bytes(&captured.stdout),"stderr":bytes(&captured.stderr)}).as_object().unwrap().clone());error})?;
    Ok(serde_json::to_value(GitResult {exit_code:captured.exit, stderr:bytes(&captured.stderr), data}).expect("Git product"))
}
fn invalid() -> Error {Error::new(Code::DependencyResponseInvalid)}
fn records(input: &[u8]) -> Result<Vec<&[u8]>> {
    if input.is_empty() {return Ok(Vec::new());}
    if input.last() != Some(&0) {return Err(invalid());}
    Ok(input[..input.len()-1].split(|b| *b == 0).collect())
}
fn status(input: &[u8], limit: usize) -> Result<Data> {
    let records = records(input)?; let mut it = records.into_iter(); let mut entries = Vec::new(); let mut truncated = false;
    while let Some(record) = it.next() {
        if record.len() < 4 || record[2] != b' ' {return Err(invalid());}
        let original_path = if record[..2].iter().any(|b| *b == b'R' || *b == b'C') {
            Some(bytes(it.next().ok_or_else(invalid)?))
        } else {None};
        if entries.len() == limit {truncated = true; continue;}
        entries.push(StatusEntry {index:(record[0] as char).to_string(), worktree:(record[1] as char).to_string(),
            path:bytes(&record[3..]), original_path});
    }
    Ok(Data::Status {entries, truncated})
}
pub(crate) fn summary(input: &[u8]) -> Result<Data> {
    let mut entries = Vec::new();
    for record in records(input)? {
        let parts: Vec<_> = record.splitn(3, |b| *b == b'\t').collect();
        if parts.len() != 3 {return Err(invalid());}
        let binary = parts[0] == b"-" && parts[1] == b"-";
        let number = |v: &[u8]| -> Result<Option<u64>> {
            if binary {Ok(None)} else {std::str::from_utf8(v).ok().and_then(|s| s.parse().ok()).map(Some).ok_or_else(invalid)}
        };
        entries.push(DiffEntry {path:bytes(parts[2]), added:number(parts[0])?, deleted:number(parts[1])?, binary});
    }
    Ok(Data::Summary {entries})
}
fn log(input: &[u8], limit: usize) -> Result<Data> {
    let fields = records(input)?;
    if fields.len() % 5 != 0 {return Err(invalid());}
    let mut commits = Vec::new();
    for f in fields.chunks(5).take(limit) {
        let text = |v: &[u8]| std::str::from_utf8(v).map(str::to_owned).map_err(|_| invalid());
        commits.push(Commit {id:text(f[0])?, parents:text(f[1])?.split_whitespace().map(str::to_owned).collect(),
            author:bytes(f[2]), authored_at:text(f[3])?, subject:bytes(f[4])});
    }
    Ok(Data::Log {commits, has_more:fields.len()/5 > limit})
}
