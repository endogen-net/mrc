# mrc-policy

## What it is

An independently buildable policy/instruction document store. Documents can be
shared; callers select ordered document revisions outside this component.
No workspace, history, model, or context-building dependency is required.

## What it consists of

A component-owned contract and input boundary, document SQL operations,
an explicit SQLite adapter, checked JSON-line output, and optional observations.

## What it produces

Immutable document revisions and explicit document reads.
It does not resolve conflicting instructions, infer inheritance, or build prompts.

## Build and use

```sh
cargo build --manifest-path components/policy/Cargo.toml
printf '%s\n' '{"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"database_init","input":{},"config":{"database_path":"/absolute/path/policy.sqlite"}}' | components/policy/target/debug/mrc-policy invoke
```

First slice only: local SQLite, no deletion, automatic policy discovery, model
calls, UI integration, or file synchronization. Supplied document content is
persistent; callers must not supply runtime credentials.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
