# mrc-tool-state

Model access to State scope allocation and read-only history through its public executable contract:

```text
Execute → mrc-tool-state → Runtime Gate target state → mrc-state invoke
```

State retains ownership of storage, scope/actor filtering, pagination and original
interaction data. The adapter does not read SQLite directly or depend on State's
implementation. It cannot record, append, settle, recover, initialize or migrate.
No new daemon or persistent adapter storage is introduced.

## Tools

- `scope_create`: empty input; allocates a fresh State-owned UUID and returns
  `{scope_id}`. No Goal, session or history row is created; no automatic retry.

- `state_history_index`: required `scope_id`; optional `after_ordinal` (default 0),
  `through_ordinal`, `actor`, and zero-based `offset`. Returns the interval count
  and an optional interaction reference at that offset.
- `state_history_read`: required `scope_id`; optional `after_ordinal` (default 0),
  `through_ordinal`, `actor`, `limit` (default 16, range 1–100), and
  `include_evidence` (default false). Continue with `next_after_ordinal`, retaining
  the returned `through_ordinal` to pin the interval. Actor filtering does not
  renumber interactions.
- `state_interaction_get`: required `interaction_id`; optional `scope_id` and
  `include_evidence` (default false). Omitted scope means lookup by globally unique
  interaction ID, not an inferred current Goal.
- `state_trace_read`: required exact `trace_id`; optional `after_id` and `limit`
  (default 16, range 1–100). Continue with `next_after_id`. This uses State's
  recorded admission trace, which need not occur inside the execution payload.
  The existing trace interface returns full interactions including evidence.

By default `state_interaction_get` and `state_history_read` return conversation
records with ID, scope, ordinal, actor, lifecycle, outcome, prompts, answer and
flags for incomplete records and refusals. Use `full: true` for full inspection.
Selecting `include_evidence: true` also selects the full record. Large records
may exceed the response limit. Use the bounded operations below for those.

### Following an interaction back to its calls

Use `state_interaction_calls` to look up earlier work without executing it again.
Omit `interaction_id` to query delivered calls for the current trace when the
configured State contains a unique match. To inspect an earlier interaction,
use its recorded ID. An optional `scope_id` must match. The short conversation
read also carries available facts, the recorded trace and steering positions
by one-based prompt number.

```json
{"interaction_id":"ID","from":87,"through":95,"view":"summary"}
```

| View | What it returns |
| --- | --- |
| `summary` (default) | Original call number, Turn when available, ID, tool, delivery state, short identifying fields and reported outcome fields |
| `arguments` | Decoded arguments for the selected calls |
| `result` | Recorded delivery with available Artifact retrieval operands |
| `changes` | Applied, unapplied and unchanged paths, hash links, qualified effects and separate Git statistics |
| `coverage` | Returned direct line ranges grouped for this page by path and file hash, tail bytes, code selections and search limits |

Use `from` and `through` for inclusive call numbers, `call_id` or `tool` for exact
selection and `contains` for a literal in the arguments. For changes or coverage,
`path` matches a reported path. A matching multi-file mutation keeps its complete
receipt. Path-selected code results also show declaration names and ranges.
A declaration, search match or unversioned tail cannot fill a gap in direct reads.
The ranges describe returned data. They cannot establish what the model understood.

The default page has 24 entries. Set `limit` to 1–100. Keep `through_items`
unchanged and use `next_from` as `from` for later pages. State budgets 5 MiB
for entry JSON. An oversized detail is marked explicitly. Use the versioned
conversation field for exact retained bytes, including any omitted metadata.
Use full evidence to investigate dispatch, incomplete or unsupported records.
The changes view covers reporting tools only. Shell, terminal and external edits
can be absent. A version gap between native receipts identifies a discontinuity
without assigning a cause.

### Bounded retrieval for large interactions

- `state_history_list`: same scope, ordinal interval, actor and page-limit selections as
  history reads, but returns only interaction metadata. Continue with
  `next_after_ordinal` and retain `through_ordinal`.
- `state_trace_list`: exact admission trace, optional `after_id`, `limit` (default 16,
  range 1–100). Returns metadata; continue with `next_after_id`.
- `state_interaction_inspect`: required `interaction_id`, optional `scope_id`.
  Returns identity/provenance/lifecycle, admission trace (nullable), an opaque `version`,
  and exact JSON-field byte lengths. No payload/evidence is transferred.
- `state_interaction_read`: required `interaction_id`, `field`, `expected_version`;
  optional `scope_id`, `offset` (default 0) and `max_bytes` (default/max 65,536, min 1).
  Fields are `input`, `execution`, `conversation`, `response`, `evidence`, and `legacy`.
  Returns exact retained JSON bytes as `data_base64`, range, `total_bytes`, `next_offset`
  and `eof`. Absent nullable content is the JSON bytes `null`, not missing data.

For large records, list/inspect first, then read selected fields in chunks. Join decoded
base64 bytes **before** decoding UTF-8/JSON: a chunk may split either. Offset equal to
field length returns an empty EOF chunk; offsets beyond it reject. This works even
when a single message or evidence entry exceeds Gate's product limit.

`expected_version` comes from list/inspect. Every chunk checks that version inside its
State read transaction. Content changes or settlement reject with `conflict`;
inspect again and restart reconstruction rather than mixing versions. This is not a
frozen snapshot, does not retain a reader session, and performs no automatic retry.
The version is a State revision token, not a content checksum. Settled content is stable;
pending content can change. Full-read tools remain available but still fail explicitly
when a result exceeds the existing Gate 16 MiB bound; they never silently truncate.

Pending history is not proof a process is running; an empty trace lookup is not
proof execution never occurred. State history is distinct from live Broker Output
and the Error archive. Process settlement and application outcome remain distinct.

## Trusted configuration and exposure

Explicitly grant the tools in a tool profile and configure Gate target `state`
with the public `mrc-state invoke` endpoint. No automatic profile changes or
self-provisioning are performed. The fixed invocation config is:

```json
{
  "runtime_gate": {
    "adapter_binary": "/usr/local/bin/mrc-runtime-invoke",
    "socket_path": "/absolute/path/gate.sock"
  },
  "state": {
    "database_path": "/absolute/path/state.sqlite",
    "timeout_seconds": 10
  }
}
```

The database path belongs to the Gate/State machine. Model arguments cannot
supply storage paths, Gate endpoints or alternate commands. Scope IDs are State
scope IDs, not assumed Goal IDs; obtain the correct association from public Goal
and runtime configuration. Missing storage fails without initialization.

The adapter checks component framing, correlation, typed result shapes, selected
interaction/scope identity, interval/page ordering and requested evidence/actor
constraints. It uses normal shared Invocation observation and Reporting; no
alternate archive, replay or fallback path is introduced.

`describe --json` and `describe_tools` are side-effect-free. Normal suite builds
and installation include the binary; installation does not expose tools or alter
services/configuration.

## Verification

```sh
cargo test --manifest-path components/tools/state/Cargo.toml --locked
cargo test --manifest-path components/wire/Cargo.toml --locked
# Build tools/state, state, runtime-gate, execute in debug, then:
python3 tests/components/tools/state/acceptance.py
```

Acceptance uses private temporary storage and a private Gate; it seeds history
through State's public API, checks the discovered tool catalogue, lightweight/legacy pagination, actor filtering,
original Unicode content, 17 MiB evidence reconstruction, split UTF-8 chunks, stale
versions after append/settlement, rejections and unchanged database bytes.
It does not use a provider or existing services.
