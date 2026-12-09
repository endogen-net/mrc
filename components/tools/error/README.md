# Read-only Error model tools

`mrc-tool-error` exposes the existing Error query interface through Gate:

- `error_list`: bounded report enumeration and correlation filters.
- `error_get`: original header, attachment metadata, and retention facts.
- `error_get_observation`: observer/settlement facts and parsing-defect pages.
- `error_read_raw`: original observed stderr, bounded byte ranges as base64.
- `error_read_evidence`: named report attachment, bounded byte ranges as base64.

Route: Execute → tool adapter → Gate target `error` → `mrc-error invoke` →
selected Error service. Error remains the archive owner. The adapter has no
archive database dependency, ingestion, export-to-files, retention management,
service startup, retry, or migration operation.

## Explicit configuration

Select this binary in a tool profile and configure an `error` Gate target invoking
`mrc-error invoke`. Neither the tool profile nor Gate route is installed/enabled
by calling these tools. The adapter receives trusted configuration, not model
arguments:

```json
{
  "runtime_gate": {
    "adapter_binary": "/usr/local/bin/mrc-runtime-invoke",
    "socket_path": "/absolute/gate.sock"
  },
  "error": {
    "socket_path": "/absolute/error.sock",
    "timeout_seconds": 10
  }
}
```

The Error socket is interpreted on the Gate/Error machine. The adapter binary
and Gate socket are executor-local. Model arguments cannot supply these paths.
`timeout_seconds` defaults to 10 and accepts 1–300. `describe_tools` requires no
configuration or service; `describe --json` documents the executable contract.

## Reading evidence

`error_list` accepts Error's original filters (`trace_id`, `report_id`,
`observation_id`, `instance_id`, `request_id`, `level`, `code`, `since_ms`) and
`after`/`limit` (1–100, default 100). Continue with `next_after` until the page is
empty. Listings observe current retained data, not a frozen snapshot.

`error_get_observation` accepts `observation_id` and `after` (default 0). Continue
its bounded defect pages with `next_after` until empty.

Byte reads require an ID, `offset`, and `length` (1–1,048,576); evidence reads also
require `attachment`, using a name returned by `error_get`. Decode `data_base64`
and continue with `next_offset`. Empty bytes only mean no bytes currently
available at that offset. Consult observation settlement/durable-through and
attachment completeness facts before drawing conclusions. Reads preserve
binary/non-UTF-8 data. Nothing silently truncates a successful range.

A successful read of a report describing failure is a successful tool operation,
not a new Error failure. Missing evidence is not proof an execution never
occurred. Process settlement is not application success. Query failures return
`result_complete:false`; dependency failures retain the original dependency code
and report/observation references in the adapter's structured stderr reporting.
The returned product also carries `dependency_code`. No automatic retry occurs.
The shared Gate product bound is 16 MiB; Error's own smaller query bounds still
apply. Oversized products fail explicitly.

## Shared result contracts

Wire's `error_store` query-result types define the original report header,
report summaries, attachment end/completeness, observation descriptors,
settlement, parsing defects, and binary ranges. Error constructs these types;
the public client and model adapter use the same operation-specific validation.
`describe --json` publishes these schemas under `x-mrc-operation-results` (with
`error_` names in the model adapter). No independent adapter result schema exists.

Absent settlement and absent attachment ends are explicit nulls, not inferred
completion. `report_complete` means all emitted attachment data has a valid end;
`end.source_complete` separately describes the original source. Invalid retained
attachments remain evidence, not a failed retrieval. Observer-owned process and
retention-gap facts remain open objects, without invented interpretation.

## Verification

```sh
cargo test --manifest-path components/tools/error/Cargo.toml
cargo build --manifest-path components/tools/error/Cargo.toml
cargo build --manifest-path components/error/Cargo.toml
cargo build --manifest-path components/runtime-gate/Cargo.toml
cargo build --manifest-path components/execute/Cargo.toml
python3 tests/components/tools/error/acceptance.py
```

Acceptance uses only temporary configuration, sockets, and a synthetic archive.
It verifies real Gate/Error routing, pagination, original Unicode reports,
binary ranges, incomplete attachments, parsing defects, missing evidence/socket
failures, and mutation/path-injection rejection. Archive database, WAL, and raw
payload hashes remain unchanged; SQLite's transient shared-memory read marks
are not archive content and are excluded from byte comparisons.
