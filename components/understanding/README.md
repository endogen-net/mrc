# mrc-understanding

## What it is

An independently buildable/installable Rust store for scope-associated settled
synthesis. **Consolidation only** is implemented. Original evidence belongs to
State; governing instructions belong to Policy. Understanding does not generate
content, call models or verify semantic accuracy.

## What it consists of

Owned operation definitions, validated JSON input, SQLite revision/publication
transactions, checked bounded output and optional lifecycle observations. The
separate [model-facing tool](../tools/understanding/README.md) calls the configured
store executable; it imports no store implementation and accesses no SQL.

## What it produces

Immutable consolidation revisions and guarded atomic current publication per
scope, carrying supplied content and explicit cumulative source-history coverage.
Expected revision 0 means no current record; stale guards or backward/changed
coverage conflict without appending a revision. Current/get/list retrieve retained
records. Lost delivery does not prove rollback.

The caller pins one State source, scope and the ordinal/interaction boundary
actually supplied for synthesis, plus the expected revision. The model-facing
publication accepts content only; model arguments cannot override these bindings.
The store checks local relationships, not model exposure or State authenticity.
Context reads configured sources; Submit prepares normal use; Run optionally records
interactions. Explicit Consolidate owns synthesis and guarded publication through
Understanding's public contract.

## Build and use

From this component directory (edition 2024):

```sh
cargo build --locked --offline
cargo test --locked --offline --test consolidation --test protocol
cargo clippy --locked --offline --all-targets -- -D warnings
```

Independent installation: `cargo install --locked --path .`.
There is no root workspace requirement. Only the shared protocol-only package is
a sibling path dependency. Unix signals/sockets and host filesystem access are
required; SQLite is bundled. No production store is inferred or initialized by
reads/publication:

```sh
printf '%s\n' '{"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"database_init","input":{},"config":{"database_path":"/absolute/path/understanding.sqlite"}}' | target/debug/mrc-understanding invoke
```

Request/product ceilings are 1 MiB/16 MiB; content is at most 512 KiB, pages at
most 1000 records.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
