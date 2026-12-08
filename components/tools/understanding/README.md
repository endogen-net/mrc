# mrc-tool-understanding

## What it is

An independently buildable/installable Rust model-facing consolidation adapter.
It constructs Understanding requests and invokes the Execute-owned common Gate
adapter using an explicit protected binding. This applies locally and remotely. It owns no store, SQL, model generation or State lookup.

## What it consists of

Owned schemas and input validation, static discovery, a dependency-reply adapter,
bounded adapter-process ownership/cleanup and checked response delivery. It imports
no component implementation and has no sibling path dependencies.

## What it produces

- `describe --json`, `--help`, `--version`: static side-effect-free information.
- `describe_tools`: one version-1 `understanding_publish` definition with closed
  content-only model parameters.
- `understanding_publish`: confirmed record identity/revision/exact coverage only
  after validating the dependency product and required child settlement.
- `understanding_current`: direct caller retrieval with empty input and bound
  scope; returns the current consolidation or explicit null. Not a second
  advertised model definition under current Execute.

`invoke` is one LF-terminated request per process, no stream mode. Consolidation
only; no model-selectable type/get/list. Conflicts, limits, known partial effects
and uncertainty remain explicit. A lost write reply is not success or rollback.
Requests/results are bounded to 1 MiB/16 MiB; content to 512 KiB. Timeout defaults
to 120 seconds (1–3600); cleanup is 2 seconds and delivery 5 seconds.

## Build and verification

From this directory (edition 2024; suite toolchain Rust 1.99.0):

```sh
cargo build --locked --offline
MRC_RUNTIME_GATE_BINARY=/absolute/selected/mrc-runtime-gate \
MRC_RUNTIME_INVOKE_BINARY=/absolute/selected/mrc-runtime-invoke \
  cargo test --locked --offline --test executable
MRC_RUNTIME_GATE_BINARY=/absolute/selected/mrc-runtime-gate \
MRC_RUNTIME_INVOKE_BINARY=/absolute/selected/mrc-runtime-invoke \
MRC_EXECUTE_BINARY=/absolute/selected/mrc-execute \
MRC_STATE_BINARY=/absolute/selected/mrc-state \
MRC_UNDERSTANDING_BINARY=/absolute/selected/mrc-understanding \
  cargo test --locked --offline --test composition -- --ignored
```

Linux/Unix process groups, signals and pipes are required. Independent installation
is `cargo install --locked --path .`; no root workspace edits are
needed. Composition uses selected built executables and temporary stores explicitly
initialized through public protocols. The tool itself never initializes storage.

## Protected binding

`understanding_binary` is removed and rejected. Profiles retain database_path,
scope_id, expected_revision and coverage under their existing tool_config entry.
They select the `understanding` target only in `execution.runtime.gate_sockets`.
Execute derives runtime_gate for invocation; retained catalog metadata contains
`runtime_target:"understanding"` but model input remains content-only. The store
path is interpreted on Understanding's host, not probed locally by Execute.

A standalone call supplies `config.runtime_gate` with absolute `adapter_binary`
and `socket_path`, plus the domain fields above. There is no direct-executable
fallback. Understanding still enforces publication transactions and revision
conflicts; this tool checks the correlated public product, scope and exact source
coverage. Gate provides only process/channel facts. An ambiguous publication is
never replayed; independently validated publication receipts remain partial
evidence when required settlement fails.

Executable/channel tests that invoke the dependency now require the two MRC_RUNTIME
binary selections above and a machine that permits AF_UNIX. Static Wire tests and
Gate process tests do not prove that socket path. See the root verification record.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).
