# mrc-artifact

## What it is

An independently installable filesystem artifact tool. It allocates writable directories and provides recursive indexes, optional mechanical text previews, and bounded retrieval.

## What it consists of

Artifact identity and directory storage, path handling, index/preview generation, retrieval, and JSON-lines/tool adapters.

## What it produces

Artifact IDs and directories, observed indexes/previews, and bounded exact content responses. Failures use structured stderr records; stdout carries only intended products or explicitly incomplete effect evidence. Each invocation handles one request.

## Reference

### Aligned contract

Discovery lists each operation once with its own request and response schemas.
The eight contracts share the `invoke` transport. Filesystem limits appear on each
operation request. The aggregate request schema remains available as a library helper.

The executable uses stdout products, structured stderr errors, and generic exits 0–3.
Input and discovery share Artifact-owned definitions; explicit Entry and direct
callers use the common request envelope. Paths and operations normalize once
before observer/storage effects. Retrieval invokes the same owned read operation
directly.

Storage and retrieval use bounded products and secret-safe stderr errors. Exit 0
requires completed work and required delivery; rejection exits 2, production
failure exits 1, and required product/record delivery failure exits 3. Persistence
publication, cleanup and uncertain durability are reported explicitly. SIGINT and
SIGTERM request cooperative shutdown between filesystem units; blocking host I/O
can delay settlement. Complete serialized responses are bounded at 16 MiB, excluding newline. Overflow
is explicit and preserves known effects/uncertainty without claiming omitted
payloads were delivered or recoverable. Discovery advertises normal, partial and
overflow result schemas.
Index/refresh retain active symlinks in place,
include their entries and exact target metadata, and never follow targets.
Existing detached-link records remain evidence; they are not restored or deleted.
The stored `removal_confirmed` flag is historical detach evidence, not a current
presence guarantee; newly observed links report false.

### Install

Requires a Rust toolchain supporting edition 2024. Platform: Linux-tested.
From this component directory:

```sh
cargo build --release --locked
cargo install --path . --locked
```

Build: `target/release/mrc-artifact`. Install: normally `$HOME/.cargo/bin/mrc-artifact`.
Keep the repository's protocol-only packages available for source builds.
Tests: `cargo test --locked`.

### Commands

```sh
mrc-artifact describe --json
mrc-artifact invoke < request.jsonl
```

`invoke` handles one newline-terminated JSON object without waiting for EOF.
`invoke --stream` is rejected. The request bound is 65,536 bytes excluding
newline. Empty/incomplete EOF, oversized or malformed frames are rejection
(exit 2); actual input I/O failure is production failure (exit 1). Later frames
are not processed. Required output/record delivery failure exits 3.
Complete duplicate-key JSON is rejected rather than choosing a last value.
No default operational mode, legacy envelope, `--describe` or observer CLI exists.

### Configuration

Every request has `protocol: "mrc-component"`, `version: 1`, `operation`, `input`
and `config`; optional request_id, output_targets and result_delivery are also accepted.

- `allocate`: empty `input`; required absolute `config.store_root`.
- `index`/`refresh`: `input.artifact_id`; required `config.store_root` and optional
  `config.preview`. Omit/null disables previews; `{}` enables them with no exclusions.
  `preview.exclude_paths` selects exact paths/directory prefixes, not globs.
- `retrieve`: `input.artifact_id`, `relative_path`, required byte `offset` and
  `max_bytes` (1–1,048,576); required `config.store_root`.
- Common output_targets selects live diagnostics, errors/warnings and results.
  Validate before connecting. Each producer publishes directly; client or broker
  owns the listener. Unavailable receivers are nonfatal. result_delivery defaults
  to required stdout; targets suppresses stdout for the hosted outer action.

Example allocation (terminate with newline):

```json
{"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"allocate","input":{},"config":{"store_root":"/tmp/artifacts"}}
```

### Execute tool boundary

`artifact_retrieve` and `artifact_retrieve_many` preserve their model-facing arguments in `input`; host options
are in `config`. `store_root` is an explicit retrieval-tool argument, not inferred
or overridden by config. Optional `config.capture_directory` is accepted but does
not cause Artifact to write capture files; Execute records the exchange.

`describe_tools` with empty `input` and `config` returns `result.tools` without
storage access. All three operations use the same one-request `invoke` transport. Old tool requests
are rejected. Successful retrieval is a product; failed retrieval emits a stderr
error and any declared incomplete effect evidence, never a stdout failure envelope.

```json
{"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"describe_tools","input":{},"config":{}}
```

Execute distinguishes required retained exchange evidence from optional rebuildable
index/preview observations. A failed optional observation cannot erase delivered
tool work. A caller explicitly requesting Artifact indexing still requires its
index product and must handle failure as that operation's failure.

`artifact_retrieve_many` accepts `input.items`: 1–16 unchanged single-tool retrieval
objects, each capped at 4,096 bytes. Artifact validates the entire request, then
reads sequentially using the same no-follow store/range reader. Results preserve
order and duplicates, identifying each by zero-based `position` and `artifact_id`.
Readable ranges are JSON strings (`encoding: "utf8"`); all other ranges, including
split UTF-8 characters, use exact `base64`. No protocol JSON is unwrapped and no
sibling file is inferred. `complete: false` identifies per-item read failures;
successful siblings remain present. A bounded successful range can still have
`truncated: true` and `eof: false`; page from `offset + bytes_read`.

The batch lives in Artifact rather than the executor so remote executors need no
shared store mount. One ordinary tool call uses one Gate request and one Artifact
invocation; no cache, scheduler or additional configuration is involved. Cancellation
remains an operation-level failure with any observed prefix explicitly incomplete.
Transport failures are not successful empty batches. See the [tool example](../tools/artifact/README.md#batch-retrieval).

## Streamed ingestion

The public `append` operation ingests a bounded base64 chunk for an explicitly
allocated artifact, relative path, expected byte offset, and EOF marker. Artifact
owns private partial files and publishes a file only after EOF; completed paths
cannot be overwritten. Invalid offsets, unsafe paths, and conflicting writes are
rejected. Interrupted transfers are not complete files. A lost acknowledgement
must not trigger automatic replay.

Run coordinates Execute capture ingestion through this operation; Execute never
opens this store. Indexing and retrieval remain Artifact operations. Remote Execute
requires neither an Artifact executable nor a shared store mount. Model-facing
retrieval is exposed explicitly by `mrc-tool-artifact` through Gate.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
