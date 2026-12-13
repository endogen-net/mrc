# mrc-tool-files

Native Rust text-file and file-discovery tools, run on the host of the selected
Execute endpoint. One executable advertises nine tools. There is no daemon,
process supervisor, shell dependency, background service, or AER dependency.

## Build and install

From the MRC repository root:

```sh
cargo build --locked --release --manifest-path components/tools/files/Cargo.toml
install -d "$HOME/.local/bin"
install -m 755 components/tools/files/target/release/mrc-tool-files "$HOME/.local/bin/mrc-tool-files"
```

Root `make` builds this component; `sudo make install` installs it with the suite. Linux is the supported execution host;
the port was built and tested with Rust 1.99.0. Rust/Cargo are build dependencies,
not runtime dependencies. Sources and the lockfile are included; no Node runtime
or separately installed `find`, `grep`, or `patch` is needed.

## Configuration and invocation

`mrc-tool-files describe --json` returns static Wire-derived discovery.
`mrc-tool-files invoke` accepts one newline-terminated MRC request, without waiting
for EOF. No operational command-line flags or implicit home-directory config.

```json
{"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"read","input":{"path":"README.md","limit":40},"config":{"cwd":"/absolute/worktree"}}
```

Every operation except `describe_tools` requires an explicit absolute `config.cwd`
on the execution host. Relative paths resolve there; absolute paths are accepted.
All file-tool target paths also expand `~` and leading `~/` using the tool process's
`HOME` on that execution host (not the CLI host). For example, `~/.config/` works
with `list_dir`, and `~/.config/mrc/config.yaml` works with `read`. Expansion belongs
to the shared filesystem resolver so reads, discovery and mutations agree. Missing
or invalid/non-absolute `HOME` rejects shorthand paths without a cwd fallback.
`~other`, `$HOME`, globs and tildes elsewhere remain literal; no shell is invoked.
`config.cwd` still requires an explicit absolute path, and mutation guards are unchanged.
The cwd is a resolution base, **not a sandbox boundary**. File permissions are
those of the account running Execute. Parent directories must already exist.
Path strings are strict UTF-8, at most 4096 bytes, without ASCII control characters.
Mutation paths must end in a filename, not a slash, `.` or `..`.

Add the executable to Execute's `config.paths`, with configuration keyed by that
same executable path in `config.tool_config`:

```json
{
  "paths": ["/home/alice/.local/bin/mrc-tool-files"],
  "tool_config": {
    "/home/alice/.local/bin/mrc-tool-files": {"cwd": "/home/alice/work/app"}
  }
}
```

Execute discovers all nine names with `describe_tools`, using empty input/config,
and invokes the selected name as the operation. Config keys are executable paths,
not tool names. Keep runtime/auth/tool-profile selection in the system that forms
the request; this executable receives its already selected configuration. For a
remote Execute endpoint, install the binary there and use that host's paths.

## Diagnostic severity

Expected operation rejections (for example a missing requested file, an edit
that does not match, a rejected patch or an invalid search regex) retain their
unsuccessful `is_error: true` tool results and publish **warning observations**.
The model can correct its request; MRC successfully delivered the failed outcome.
Native causes, error codes, correlation and effects are not hidden or rewritten.

Classification belongs here, at the operation boundary, not in a CLI list of
error codes or message-text heuristics. The same `file_not_found` code from an
unusable configured cwd is a runtime failure, not a handled missing target.
Protocol, required-delivery and internal failures remain **errors**, as do file
failures with applied, uncertain, durability-unconfirmed or cleanup-pending
effects. Shared CLI presentation uses the selected theme's warning colour for
handled rejections and red for hard errors, including in Wizard and Witch.

## Tools

| Tool | Input | Behavior |
| --- | --- | --- |
| `read` | `path`, optional `offset`, `limit` | One-based line paging, whole-file SHA-256, exact UTF-8 content. Default offset 1, limit 200. |
| `read_tail` | `path`, optional `limit`, `max_bytes` | Last up to 200 lines / 65536 bytes (defaults: 200 / 16384), including large logs. Exact UTF-8 suffix, zero-based start/end byte range, observed size, omission and partial-leading-line facts. No whole-file hash or follow mode. |
| `write` | `path`, `content`, optional `mode`, `expected_sha256` | Default `create` never overwrites; `replace` requires the current hash. Hash is invalid with create. |
| `edit` | `path`, `old_text`, `new_text`, optional `expected_sha256` | Replace exactly one occurrence; overlapping matches count toward ambiguity. |
| `apply_patch` | `input`, optional `expected: [{path,sha256}]` | Strict text patch, including add, update, move and guarded delete. |
| `list_dir` | `path`, optional `depth`, `limit`, `include_hidden`, `detailed` | Depth 0 lists direct children. Recursive depth at most 20. |
| `find_files` | `path`, `pattern`, optional `limit`, `include_hidden`, `include_directories`, `detailed` | Bounded glob matching. Directories excluded by default. Symlinks may be returned. |
| `search_text` | `path` **or** `paths`, `query`, optional `mode`, `result_mode`, `before_context`, `after_context`, `case_sensitive`, `include`, `exclude`, `limit`, `include_hidden` | Literal (default) or Rust-regex in regular UTF-8 files. Default `result_mode: "matches"` returns occurrences; `"files"` returns matching paths once without excerpts. Excludes prune matching directories. Root may be a regular file or directory. Explicit files use their basename for include/exclude globs and are searched even when hidden-file traversal is disabled. |
| `file_info` | `path`, optional `follow_symlinks` | Metadata; symlink target metadata only when explicitly requested. |

All shapes reject unknown fields. Omit optional hashes rather than sending null.
Read/write/edit files are limited to 2 MiB. Read returns at most 200 complete lines
and 16 KiB per page; a first line larger than that fails with `output_limit`.
BOM, CRLF and final newline bytes are preserved. Empty files have zero lines;
offsets past EOF return empty content. Hashes are lowercase SHA-256 over all bytes.

`list_dir` and `find_files` return the absolute `root` once. By default each
entry contains just `relative_path` and `kind` (file, directory, symlink or
other). With `"detailed": true` each entry contains `relative_path`, absolute
`path` and nested `metadata` with `kind`, `bytes`, `mode`, `links` and
`modified_ms`. Both views use the same traversal, ordering and `scan` fields.
The recorded result reflects the view requested at the time. A later listing
observes the filesystem again.

Listing/search limits default to 100 and cannot exceed 100. Hidden entries are
included by default. Discovery never descends through directory symlinks; search
does not read symlink files. At most 20,000 entries are admitted across a traversal,
including filtered names. Direct children are depth 0; descent is bounded at 20.
Each directory's admitted entries are sorted before processing. If a directory
exceeds the traversal budget, the admitted subset depends on filesystem enumeration
order; this is not a guaranteed globally sorted first page. Results are not a
filesystem snapshot or a complete index. `scan.truncated` and `scan.skipped` state
the bounds or omissions, including depth limits, unreadable paths, oversized or
binary files and invalid UTF-8. A missing or unreadable root fails the operation.

Globs support `*` and `?` within a path segment, `**` across segments, and `**/`
for zero or more directory prefixes. Patterns without `/` match basenames.
Braces, bracket classes and backslash escapes are not supported. Patterns are
relative; empty, `.` and `..` segments are rejected. `include`/`exclude` each allow
32 patterns of at most 1024 bytes. Empty include means all regular files; excludes
win. Includes filter files only, never directory traversal. Excludes match files
and directories: a directory matching either its relative path or that path with
a trailing `/` is pruned before reading its contents. Thus `target`, `target/**`
(at the root), and `**/target/**` (at any depth) exclude those subtrees.
`scan.skipped.excluded_directory` counts pruned directories, not their unseen
descendants. Intentional pruning does not set `scan.truncated`; directory entries
themselves still count toward `scan.visited`. Explicit roots are the requested
scope; directory exclusion applies to their descendants, relative to each root.
Search files are limited to 1 MiB. NUL-containing files are skipped as binary.
Queries are at most 1024 bytes and cannot contain CR, LF or NUL. Lines are numbered
from 1; columns count Unicode scalar values from 1 in the original line, even when
lowercasing expands a character. Case-insensitive search uses Unicode lowercase,
not normalization or full case folding. Excerpts contain the first 4096 bytes,
ending on a UTF-8 boundary; `line_truncated` reports omitted text. A match's column
may lie beyond that excerpt.

### Contextual search and log tails

`search_text` accepts one `path` or 1–16 `paths`, each a file or directory.
Results identify `roots`. Match and traversal budgets are shared across roots;
canonical file paths are searched once after filters admit them. Globs are relative
to each root (basename for explicit files). Git ignore files are **not** interpreted.
`mode: "regex"` uses the Rust `regex` dialect (no lookaround/backreferences),
line by line with finite compiled-size limits. Invalid regexes are correctable
operation errors. Regex case-insensitivity uses Unicode simple folding; literal
case-insensitivity retains the lowercase behavior described above. Zero-width
regex matches are allowed and count toward the match limit.

`before_context` and `after_context` each admit 0–20 lines. Context is returned as
merged `context` regions with a path, one-based `start_line`, and consecutive line
records. Context lines have the same excerpt limit as matches. The shared 256 KiB
context budget includes record overhead; exhaustion sets `scan.truncated` and
`scan.skipped.context_output_limit`. Match results remain independent of context
omissions. Scans are observations, not multi-file snapshots.

`result_mode: "files"` returns a `files` array of matching absolute paths, once
per admitted canonical file. It stops matching a file after the first occurrence;
the existing bounded file capture and UTF-8/binary checks still apply. `matches`
and `context` are empty in this mode. Nonzero context options are rejected rather
than ignored. In the default `"matches"` mode, `files` is empty and existing
occurrence/context behavior is unchanged. The result limit counts matching files
in files mode and occurrences otherwise. An additional result beyond the limit
sets `scan.truncated`; exactly filling the limit alone does not. Budgets remain
shared across roots. For example:

```json
{"path":".","query":"execution.settings","result_mode":"files","exclude":["target",".git"]}
```

`read_tail` seeks directly to a byte-bounded suffix, so it does not load a large
log in full or impose the source-read 2 MiB file limit. It preserves CRLF and final
newline spelling, trims an initial split UTF-8 scalar, and rejects other invalid
UTF-8 in the selected window. The last line need not end in a newline. A leading
line cut by the byte bound is explicitly partial. A detected size/identity change
during the read returns `file_changed`, with no automatic retry. No hash of the
suffix is offered as a file revision.

## Patch dialect: mrc-text-patch/1

The patch string starts with `*** Begin Patch\n` and ends with `\n*** End Patch`,
with **no trailing newline** after the end marker. Patch text itself uses LF.
This is a small explicit text dialect, not GNU patch or Git's unified diff format.

```text
*** Begin Patch
*** Add File: new.txt
+first line
*** Update File: existing.txt
@@
 unchanged context
-old line
+new line
*** End Patch
```

- Add accepts one or more `+` lines, creates LF text with a final newline and
  requires an absent destination. Use `write` for empty files.
- Update accepts `@@` or `@@ exact anchor line`, followed by context (` `), removed
  (`-`) or added (`+`) lines. At least one actual change is required per hunk.
  An anchor selects a unique original line and starts the search after it.
- A hunk must match exactly once in the remaining original text. Hunks are ordered
  and cannot overlap. There is no whitespace correction or fuzzy matching.
- Insertion-only hunks require an anchor or a final `*** End of File` directive.
  The EOF directive requires the selected hunk to end at the original EOF.
- `*** Move to: destination` may immediately follow an Update header. It creates
  the destination before deleting the source; the destination must be absent.
- `*** Delete File: path` has no body and requires an exact-path hash in `expected`.
  Update hashes are optional; add hashes and unused preconditions are rejected.
- Header paths are literal: trailing spaces are not silently trimmed. All source
  and destination aliases are reserved after canonicalizing existing parents;
  duplicate targets are rejected before publication.

Update preserves BOM, uniform LF/CRLF and final-newline convention. Mixed line
endings and bare CR are rejected. Removing all lines preserves an existing BOM.
Limits: 256 KiB patch, 16 file operations, 128 hunks, 2 MiB per resulting file,
16 MiB combined original/result text. All target checks and planning complete
before staging and publishing any change.

## Mutation settlement and concurrency

Mutation targets must be ordinary regular files, with one hard link and no
setuid/setgid/sticky bits. Final symlinks are rejected. Replace preserves ordinary
permission bits; creation uses `0666 & ~umask`. Replacement creates a new inode;
ownership follows normal creation rules, and ACLs/xattrs are not preserved.

New content is staged in the same directory, verified, fsynced and closed before
publication. Create uses a no-overwrite hard link; replace uses rename; delete
uses unlink. Parent directories are fsynced. Stages use `.mrc-files-<uuid>.tmp`
names and are removed during settlement. Changes whose content is already equal
are reported in `unchanged` without replacing the inode.

Hashes and metadata identities are checked again before effects. These are
optimistic stale-edit checks, **not a kernel compare-and-swap guarantee**: an
external writer can still race the final check/publication. There is no lock
service. Per-file publication is atomic; a multi-file patch or move is not a
transaction. Receipts report `applied`, `unapplied`, `unchanged`,
`durability_unconfirmed` and `cleanup_pending`. No rollback is invented.

SIGINT/SIGTERM stop further effects at checkpoints and trigger stage cleanup.
An already completed final publication keeps its result. Failed directory fsync
or required cleanup is failed/uncertain, not success. Filesystem syscalls remain
OS-bound; no hard wall-clock cleanup guarantee is claimed. SIGKILL or a crash can
leave stages or partial effects. Inspect receipts and files before retrying;
loss of stdout does not establish that nothing changed.

## Protocol and tests

Wire owns requests, result types, schemas and shared error codes in
`components/wire/files/src/tool_files.rs`. Core modules own filesystem effects, patch
planning and traversal. Entry owns signals, framing, required delivery and the
optional output targets selected by kind/component. Runtime/auth profiles are not
loaded by this component.

Request bound: 16 MiB; product bound: 4 MiB, excluding LF. Execute currently has a
smaller **1 MiB encoded tool-request bound**, so the effective write/edit payload
through Execute must fit that envelope, including JSON escaping. This port does
not change Execute's resource policy. Direct invocation retains the tool bound.

Exit 0 means a complete product with settled required effects; exit 1 means
production failure, 2 means admission rejection, 3 means required delivery failed.
Failures after admission return `result_complete:false` plus effect receipts on
stdout and a constructed Wire error record on stderr. Rejected frames have no
product. Required stdout/stderr delivery is bounded to 5 seconds per channel for
pipes/sockets; regular-file/device I/O remains OS-bound. Optional sockets use
independent nonblocking attempts; their absence never changes the operation.

```sh
cargo test --locked --manifest-path components/tools/files/Cargo.toml
cargo build --locked --manifest-path components/execute/Cargo.toml
MRC_FILES_TEST_EXECUTE="$PWD/components/execute/target/debug/mrc-execute" \
  cargo test --locked --manifest-path components/tools/files/Cargo.toml --test execute -- --ignored
```

The Execute test is deliberately explicit and ignored without a selected
executable. It covers discovery, all nine calls and stopping after a failed
write. Other focused tests cover schemas, exact text behavior, stale hashes,
unsafe mutation targets, patch preflight, cancellation after a move's first
effect, Unicode search, framing, absent optional channels and broken stdout.
Live socket delivery requires a host allowing AF_UNIX; unavailable-channel
behavior is tested independently.

## Provenance

The original port drew on the earlier server’s text-file, mutation, discovery
and patch modules (`src/filesystem/{text-files,mutations,discovery}.js` and
`src/patch/text-patch.js`) and their tool registrations. The MRC tool exposes
these operations through its native Wire contract.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).

## Reviewing recorded changes

The `changes` view of [recorded operations](../state/README.md) uses the
applied, unapplied and unchanged paths in a receipt, including partial results.
An MRC patch move has a `moves` entry only after both destination creation and
source deletion were reported applied. A deletion records its own event and
available prior hash. A later creation at the same path has a separate receipt.
Neither operation rewrites earlier records. This feature adds no preimage
archive. Previously supplied arguments or captured inputs may contain old text.

The internal `review` library reads file and code receipts without opening
the workspace. Matching hashes link observations. Different versions reveal a
gap, even when the intervening writer was outside MRC. No result can prove
that a path remained untouched between two observations.
