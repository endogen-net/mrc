# mrc-state

One-shot SQLite owner for scoped/standalone interaction history and evidence.
State allocates scope IDs through `scope_create`; existing caller-supplied opaque
association keys remain accepted for history compatibility. State does not resolve goals,
select runtimes, or manage activities. Goal definitions belong to
[mrc-goal](../goal/README.md). Wire owns operation/product shapes.
All operations use `invoke`, one bounded JSON line with a required trace UUID.

`interaction_record` with a scope requires `expected_history_head`. The transaction
checks the latest recorded ordinal, including pending interactions, before inserting
the next ordinal. A stale head returns `conflict`. Host owns live run scheduling.
Standalone interactions have neither a scope nor a shared history bucket.
Run retains its receipt/settlement ownership; State does not decide replay policy.

```sh
cargo build --locked --manifest-path components/state/Cargo.toml
printf '%s\n' '{"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"database_init","input":{},"config":{"database_path":"/absolute/state.sqlite"}}' | mrc-state invoke
```

### SQLite contention configuration

State's interface `config` accepts optional `busy_timeout_ms`, defaulting to
**10000 milliseconds (10 seconds)**. Set it alongside `database_path` in the
runtime profile's Context State interface configuration (`context.config.state.config`), for example:

```json
{"database_path":"/absolute/state.sqlite","busy_timeout_ms":10000}
```

For interaction recording, set the same option at `recording.busy_timeout_ms`
in the runtime profile. Submit carries it to Run, which forwards it to State;
it also applies to State recovery requests. Context and recording may select
different wait budgets. Recording's separate `timeout_seconds` limits the entire
State invocation; allow more than the busy wait (for example, 30 seconds).

Existing configurations need no changes. Values must be integers from 0 through
2147483647; zero disables lock waiting. SQLite waits up to this duration when
handling lock contention, not for the lifetime of a goal. Transactions cover one
State request and are committed/closed before that invocation returns. A timeout
still reports a database error; there is no automatic replay of mutations.
Cancellation can be delayed by an in-progress SQLite busy wait. The timeout is
not an overall request deadline, and callers' deadlines should allow for it.

`database_init` creates schema 13 or upgrades versions 1–6 and 8–12 in one transaction.
With `input: {"create_only": true}`, State atomically reserves a new database
path and rejects any existing entry with `file_exists`. The parent directory
must already exist. Failure after creation may leave a file for manual inspection;
State does not delete it. Omitted `create_only` defaults to false, preserving
repeat-safe initialization.
Format 7 requires an explicit runtime export/migration; it is never auto-upgraded.
`database_export_runtimes` returns the old definitions only for migration.
`database_migrate` takes a complete `runtime_references` mapping of `id`,
`runtime_ref` and `expected_definition`; it compares exports, rejects active work,
replaces the goals schema and removes the runtime registry atomically. The client
owns file export. Historical goal/activity tables and selections remain archived, with no active
CRUD or lifecycle API. `database_export_goals` pages retained definitions for
explicit migration into Goal; no source data is removed. Fresh databases create
no goal or activity registry. History and legacy checkpoints remain retained.

Pending work belongs to [mrc-queue](../queue/README.md), which owns its own SQLite
store. State has no active queue API. Fresh databases create no queue tables.
Old queue tables remain retained, unchanged; `database_export_queues` provides
read-only, bounded pages for explicit Queue import. No source data is deleted.

Schema 12 supports ordinary reads immediately. The first successful
`interaction_record` upgrades it to schema 13 in the recording transaction by
removing the old pending-row index. Reads preserve the on-disk schema version.

### Lightweight history navigation

`history_index` accepts `scope_id`, `after_ordinal`, optional
`through_ordinal`, and optional zero-based `offset`. With no offset it returns
a count and pinned upper ordinal only. With an offset it also returns that
page's ID and ordinal, or null if out of range. It reads indexed history metadata,
not interaction JSON, evidence, prompts or answers. The lower boundary is
exclusive and the upper boundary inclusive; later inserts do not shift a pinned
interval. Use `history_read` to retrieve the selected interaction. This is a
read-only operation and requires no database migration.

### Recording after an interruption

A power loss can leave an interaction pending with its last committed receipts.
Once Host admits a fresh prompt, State records it under a new interaction ID at
the next ordinal. The interrupted interaction keeps its input, receipts and
lifecycle. Context already skips incomplete interactions when assembling replay.
A later append or settlement addresses the original interaction by ID.

### Transport bounds versus retained history

The 128 MiB request and response limits bound individual protocol exchanges, not
an interaction's accumulated durable record. `interaction_append` returns a small
count/lifecycle receipt, so prior stored evidence does not consume its response
allowance. Storage/transaction failures still reject or report uncertainty normally.
No retained content is truncated to fit a transport limit.

Reads retain their response bounds. `include_evidence:false` omits evidence at the
storage read boundary without deleting it. A full-evidence interaction larger than
the response bound still returns `response_limit`; history pagination is by
interaction, not by chunks within one interaction.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

## Interaction submitter provenance (schema 11)

State stores immutable `actor` metadata on each interaction, independently of
provider message roles, Goal identity, and operating-system identity:

```json
{"kind":"user"}
{"kind":"model","id":"wizard"}
```

`interaction_record` accepts this metadata; omission means the ordinary human
submitter. Model entry points must explicitly supply a model identity. This is
provenance, not authentication or authorization. Append/settle cannot replace it.
`interaction_get`, `history_read`, and `trace_read` return it with each interaction.
`history_read` and `history_index` accept an optional exact `actor` filter. Omission
reads all actors; filtering preserves the original scope ordinals and head,
including across pagination. Context/history assembly is not implicitly filtered.
Artifact and Error storage are unchanged.

Submit accepts `input.actor`; the ordinary CLI explicitly supplies `user`.
Submit freezes that selection into Run's `config.recording.actor`, and Run sends
it to State. Direct Run callers can select it in that recording configuration.

### Explicit upgrade

Schema 10 is not automatically opened as schema 11. Before deploying the coordinated
State/caller update, settle activities and take a consistent SQLite backup of the
operational database (SQLite backup API, not a bare copy of an active WAL database).
Run the new State executable's public `database_init` operation against the intended
database, explicitly. This transaction upgrades compatible prior formats and
backfills **every existing interaction as `{"kind":"user"}`**, per the confirmed
provenance of existing history. Version 7 still requires its existing explicit
runtime-export/migration procedure; that procedure also performs the actor backfill.

The upgrade adds one column and index; it does not rewrite input, execution,
conversation, response, evidence, identifiers, timestamps, lifecycle, or ordinals.
Repeated initialization of schema 11 does not reset model identities. Do not resume
old caller binaries that cannot decode the new interaction products.

### Explicit interruption acknowledgement

`interaction_recover` accepts a previous `trace_id` and exact `scope_id`, returns
its `interaction_id` (or null when recording never began), and acknowledges a
pending interaction with outcome `unknown`. It preserves partial conversation,
evidence, actor and execution provenance and never overwrites a settled outcome.
Multiple matching interactions reject as ambiguous. This is an explicit writer
operation—not a health check, process cancellation, or proof of remote settlement.
Submit uses it for an explicitly resumed request before Context preparation.

New interactions retain `execution.submission`: `path` (`direct` or `queue`),
optional `previous_trace_id` and resolved `previous_interaction_id`. This is
separate from immutable `actor`; queued user work remains user-submitted. Existing
history is not backfilled or migrated for these execution metadata fields.


## Bounded interaction inspection

In addition to the existing full `history_read`, `trace_read`, and `interaction_get`,
State exposes read-only `history_list`, `trace_list`, `interaction_inspect`,
`interaction_calls` and `interaction_read` public operations (see `describe --json` for exact Wire schemas).
List operations return lightweight identity/provenance/lifecycle metadata and JSON-field
byte lengths, never whole conversations or evidence. History intervals and actor filtering
retain their existing ordinal semantics. Direct list limits are 1–1000; model tools cap
pages at 100. Trace pagination uses stable interaction IDs, not inferred timestamps.

Use `interaction_calls` with `{"query":{"interaction_id":"ID","from":87,"through":95}}`
to select a range of proposals and recorded deliveries. State reads only that
interaction's identity and conversation in one read transaction. No execution
evidence blob is loaded. It parses the conversation for each query. Calls retain
their one-based proposal numbers. The call ID associates deliveries regardless
of arrival order. Duplicates are ambiguous. A missing result establishes no outcome.

For `git_apply`, the summary includes the requested `mode` (`check` or
`apply`) alongside `patch_path`. State reads both from the recorded arguments,
including on older recordings. A check can succeed without changing any file.
The changes view uses the separate Git application report.

Omitting `interaction_id` selects the unique recording for the envelope trace,
optionally narrowed by `scope_id`, and returns only calls with recorded deliveries.
An absent or ambiguous trace fails explicitly. For paging, repeat the selection
with the returned `through_items` and use `next_from` as `from`. This pins the
append-only prefix, including which deliveries had arrived. See the [State
tool](../tools/state/README.md) for views, filters and their limits.

Inspect/list supplies a State-issued opaque `version`. `interaction_read` requires it
as `expected_version`, along with an explicit field, byte offset and `max_bytes` in
1–65,536. Selectable fields: input, execution, conversation, response, evidence, legacy.
The result is exact stored JSON bytes encoded in base64, with total length, next offset
and EOF; SQL NULL is represented by JSON `null`. Chunks may split UTF-8 and JSON tokens.
Each read uses the existing State transaction. A changed version rejects with `conflict`;
callers must inspect again and restart reconstruction, not combine old/new chunks.
No reader sessions, snapshots across requests, payload copies, or automatic retry exist.

The version fingerprints State's immutable metadata, payload byte lengths and lifecycle.
It relies on State's current append-only conversation/evidence and one-time settlement
contracts; it is not a content hash. Any future operation that replaces retained content
must extend this revision contract. Reads select lengths and bounded BLOB substrings at
the storage boundary rather than materializing the full interaction. No storage migration
or schema-version change is needed. State history remains distinct from Broker Output,
Error evidence, and Host process settlement.

## Independent scope allocation

`scope_create` with `{}` returns `{"scope_id":"<fresh UUID v4>"}` using State's
public invocation (and the ordinary `scope_create` tool). It allocates a history
identity, not a Goal, session, resource association, or interaction. Use the returned
string in existing scope history operations. No Goal lookup or cascade exists;
multiple UI organizations can retain the same scope and its history continuity.

Allocation requires a valid initialized State store but writes no history row or
scope registry. A scope's history starts on first interaction; empty history reads
remain valid. There is no persistent schema change or new migration. The current
State format and existing explicit legacy migrations remain unchanged. Existing
opaque caller-supplied scope IDs continue to work; nothing rewrites their history.

## Interaction notes in schema 12

### History transfer projection

`history_read` defaults to `projection: "full"`, preserving original reads. Explicit `projection: "conversation_v1"` returns the same identity, input, terminal response, lifecycle/outcome, timestamps, note, range and pagination, but sets `execution` to null and filters `conversation` to user messages and count-only developer/reasoning markers (null content). The result echoes the projection, including on empty pages. Tool calls/results, continuations and intermediate assistant messages are filtered inside SQLite before serialization. `include_evidence` is independent; Context requests false.

For a nonempty string array in `response.summary.texts`, the compact transfer carries only its last text, omitting the duplicate intermediate assistant bodies. Other response fields remain unchanged so Context can still validate the recording contract. Empty or malformed text arrays are not repaired by the projection. Context requires the returned projection to match the requested projection in both directions; there is no silent full-row fallback.

This is a storage transfer view, not a Run-response interpreter: Context still validates terminal answers and represents pending/failed interactions. Transferred input and response contents remain byte-budgeted. Both `interaction_get` and `history_read` support `conversation_v1`. The model-facing adapter defaults to that transfer and offers explicit full inspection. Native callers default to original records. No additional database migration is needed.

State stores an optional `history_note` in the same transaction that settles the interaction. Both `interaction_settle` and a completing `interaction_append` accept it. The note describes the user request and confirmed outcome. Original input, response and evidence keep their existing representation.

`history_window` takes a scope, a lower ordinal bound and the two limits. State returns a fixed history head, the lower bound for raw reads and ordered references. Its note query selects only ordinal, ID, outcome and the note column. `history_list` and `interaction_inspect` also expose recorded notes. Use `interaction_get` for the original and `interaction_read` for bounded field reads.

Run the owner's existing `database_init` operation explicitly on each schema 11 database to migrate to schema 12. Existing rows acquire a nullable column. An absent note stays absent. New and migrated databases support the same operations.
