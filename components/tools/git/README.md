# mrc-tool-git

One-shot, read-only Git tools on the selected execution host. No daemon, index
service, shell command generation, network operation, or repository mutations.
Wire owns contracts in `components/wire/src/interfaces/tool_git.rs`; this tool owns fixed
Git argument construction, porcelain decoding and child-process settlement.

## Tools

- `git_status`: index/worktree status codes, exact filenames, original name for
  reported renames/copies, and explicit page truncation. Default/max 100 entries.
  Conflicts retain Git's two-column status rather than inventing a resolved state.
- `git_diff`: `mode` is `patch` (default), `summary` (per-file added/deleted line
  counts, explicit binary flag), or `whitespace_check` (findings plus Git text).
  `scope` is `worktree` (index versus files), `staged` (HEAD versus index), or
  `revisions` (required `base`, optional `head`; omitted head compares base with
  worktree). Renames are deliberately represented as deletion/addition in diffs.
- `git_log`: bounded commit IDs, parents, author name, author timestamp and subject.
  Optional `revision` accepts Git revision/range syntax. Default/max 100 commits;
  `has_more` comes from one additional commit. Continue using an explicit revision
  range. No arbitrary log flags, signature checking or automatic fetch.

All operations accept an optional absolute `cwd`, overriding the configured
starting directory with no fallback if it is invalid. They accept up to 32 literal `paths`, relative to configured cwd; Git
pathspec magic is disabled. Status and diff filenames are repository-root-relative,
including when cwd is a subdirectory. Text is exact UTF-8 where valid; otherwise
`{"base64":"..."}` preserves bytes, including non-UTF-8 filenames. No lossy decoding.
Patch and whitespace reports retain Git's own formatting; status, summary and
commit facts are structured, not parsed from a human status/table display.

Git rejections are delivered as `is_error:true` with stderr and exit context.
Whitespace-check exit 2 is a successful observation with `findings:true`, not a
launch or transport failure. Launch, timeout, output-limit, decoding and cleanup
failures produce an incomplete product and a constructed component error.

## Build and configuration

```sh
cargo test --locked --manifest-path components/tools/git/Cargo.toml
cargo build --locked --release --manifest-path components/tools/git/Cargo.toml
```

Root `make`/`make install` include this executable. It is also selected by Setup's
compiled-in `default-tools`; explicit custom tool profiles must add it themselves.
Install on the execution host, then include its path in the selected tool profile's
`tool_binaries`. Execute supplies the configured working directory through existing
`working_directory_config: "cwd"` discovery.

Direct invocation:

```json
{"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"git_status","input":{},"config":{"cwd":"/absolute/worktree"}}
```

Trusted configuration may set an absolute `git_binary` (default `/usr/bin/git`)
and `timeout_seconds` (default 30, 1–300). The installed Git is a runtime dependency;
no credential discovery or borrowing is performed. Discovery requires no Git or
repository. Unknown fields and duplicate JSON keys are rejected.

The process has a clean environment, no stdin, pager, external diff, textconv,
fsmonitor hook or optional index writes. System/global Git config and system
attributes are disabled; repository-local configuration still participates in
ordinary Git interpretation. Submodule inspection is excluded. A bounded local-config probe rejects partial-clone/promisor repositories before
object-reading commands, rather than relying on Git-version-specific lazy-fetch
switches. `GIT_NO_LAZY_FETCH` is set as well. These controls are not a sandbox for malicious Git
binaries or repositories. Do not use an untrusted executable as `git_binary`.

The config probe and selected query run sequentially, each with an owned Git
process group and configured timeout. Cancellation, timeout or output-limit
stops it; no automatic retry. stdout is bounded to 256 KiB and stderr to 16 KiB;
exceeding either returns an explicit limit failure rather than parsing cut-off
porcelain as complete. Narrow `paths` or the requested revision scope after a limit.
Normal completion and stop paths signal the owned group before direct-child reap;
cleanup has a two-second deadline and uncertainty is reported. Killing a process
group is not proof of settlement of arbitrary escaped descendants.

Request/product bounds are 1/4 MiB excluding LF. Required output delivery is bounded
for pipes/sockets; optional selected output targets use the shared publisher.
The tool is not a filesystem snapshot: another writer may change files between
observations. Builds and mutations remain in Exec/Files.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).
