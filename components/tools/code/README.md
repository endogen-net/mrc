# mrc-tool-code

Rust source navigation through the ordinary MRC tool executable protocol. Disk
files are authoritative: each invocation reads current source, parses it using
bundled Tree-sitter Rust, extracts a bounded result, and discards the tree.
There is no persistent index/cache, watcher, daemon, warm-up or synchronization.
No files are modified. Existing Files tools remain responsible for editing;
Git, Cargo, formatters and code tools all use the same disk paths.

## Tools

- `code_outline`: explicit file; default declaration depth 1. Select a container
  to expand its children, or raise depth (maximum 8). Returns signatures,
  containing scopes, source boundaries, child counts and parser-error facts.
- `code_read_item`: explicit file and selector; returns one entire declaration.
  Attached outer documentation and attributes are included by default. Oversized
  items return their range and `item_too_large`, never cut-off source.
- `code_find_declarations`: 1–16 explicit files/directories, declaration name,
  optional kind, and optional substring matching. Exact matching is the default.
  This is declaration search, not a compiler symbol/reference resolver.

Examples of model arguments:

```json
{"path":"components/setup/src/profiles.rs"}
```

```json
{"path":"components/setup/src/profiles.rs","selector":{"by":"name","name":"read"}}
```

```json
{"paths":["setup/src","wire/src"],"name":"Profile","substring":true}
```

Selectors use `{"by":"name","name":"f","scope":["module","impl S"],"kind":"function"}`
or `{"by":"byte","offset":1234}`. Scope strings come directly from prior tool
results: they describe lexical containment, not resolved Rust paths. An impl's
name is its source header, excluding the body. Position selection returns the
innermost containing declaration. Duplicate names return candidate declarations
with `selection:"ambiguous"`; no arbitrary selection. A selected outline lists
children, not the container again. Named fields and enum variants are included;
unnamed tuple fields are not separate declarations.

Ranges use zero-based UTF-8 byte offsets, end-exclusive, and one-based source
lines. `attached_start_byte` includes associated docs/attributes. Read results
include the actual returned `source_range`. Every returned file has a SHA-256
of the complete bytes parsed. Optional `expected_sha256` on item reading refuses
stale source with `selection:"stale"`. Existing edit/patch operations can use the
same whole-file hash. Positions/hashes are version-specific, not durable IDs.
Files read during one search are not an atomic multi-file snapshot.

## Boundaries and limits

Rust only; syntax trees do not expand macros, evaluate `cfg`, resolve references,
or provide authoritative call graphs. Conditional declarations are still visible;
attached attributes can be read with their items. Macro token trees remain opaque.
Parse recovery is identified by `parse_has_error` and per-item `has_error`;
`result_complete:false` prevents treating recovery as exhaustive results.
`extraction_complete` reports traversal/extraction limits separately.

Each file is UTF-8 and at most 2 MiB. No final file symlinks or encountered symlink
directories are followed. This is not a filesystem sandbox; explicit paths may
contain ordinary ancestor symlinks. Non-regular files are rejected without reading
pipes/devices. Paths are execution-host paths, relative to trusted absolute
`config.cwd`; Execute injects its normal working directory. No fallback on an
invalid working directory.

Directory searches do not process gitignore and skip directories named `.git`
and `target` (an explicitly selected root can still be searched). Limits: depth
20, 20,000 visited/queued entries, 128 parsed files, 32 MiB input, 100 returned
declarations; extraction at most 200,000 tree nodes, 4,096 declarations and 256
syntax nesting levels per file, 64 containing declarations and 4 MiB of extracted
name/signature/scope strings. Parsing/extraction has a 2-second per-file budget;
search work has a 10-second budget, checked between filesystem steps. Filesystem
latency itself is OS-dependent. Cancellation stops parsing/traversal.

Signatures are bounded to 1,024 bytes, explicitly marked if shortened. Complete
item source is at most 256 KiB; aggregate file-result encoding is at most 1 MiB.
Omissions, errors and limits are explicit. After limits, narrow the requested
scope rather than assuming absence. Successful empty declaration searches differ
from failed reads. `selection` distinguishes `ok`, `not_found`, `ambiguous`,
`stale`, and `item_too_large`. No partial source is presented as a complete item.

## Integration and verification

Wire owns public types/schemas; tool-code owns filesystem access and syntax
extraction. Optional publication uses existing Output transport. Describe/invoke,
framing, errors, cancellation and delivery follow the component frame. There is
no new Gate route or Run/Turn behavior.

Root `make` builds `mrc-tool-code`, and `make install` installs it. `default-tools` includes it;
custom programming profiles must add the executable with `{}` configuration
(Execute supplies `cwd`). Already prepared Runs retain their tool snapshots.

```sh
cargo test --manifest-path components/tools/code/Cargo.toml --locked
MRC_CODE_TEST_EXECUTE="$PWD/components/execute/target/debug/mrc-execute" \
  cargo test --manifest-path components/tools/code/Cargo.toml --locked --test execute -- --ignored
```

Tree-sitter 0.26.9 (MIT) and tree-sitter-rust 0.24.2 (MIT) are pinned dependencies;
the grammar is compiled into the executable, requiring a C compiler at build
but no parser installation at runtime. Dependency notices remain in crate source.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).
