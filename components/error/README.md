# mrc-error

Independent error retention service. Original stderr bytes are authoritative;
report/frame indexes support lookup and incremental retrieval. It does not read
Output sockets, State history, Artifact data or component stdout.

Commands:

```sh
mrc-error serve --socket /absolute/error.sock --directory /absolute/private-store
mrc-observe --error-socket /absolute/error.sock -- /absolute/v2-producer
mrc-error list --socket /absolute/error.sock --trace UUID
mrc-error get --socket /absolute/error.sock --report UUID
mrc-error read --socket /absolute/error.sock --report UUID --attachment body --offset 0 --length 65536
mrc-error export --socket /absolute/error.sock --trace UUID --directory /absolute/new-export
```

Export follows explicit `causes` and `related` report links across traces, with
cycle detection. Linked reports bring their observations, dependency observations
and attachments into the bundle; missing references appear in
`unresolved.ndjson`. A successful lookup alone is not treated as exported evidence.
Files are private and covered by `MANIFEST.sha256`.

Only the service opens the database. The optional `--capacity-bytes` currently
limits retained raw payload bytes, not total SQLite/index/filesystem allocation.
Requests are bounded at 128 KiB, reads at 1 MiB decoded data, replies at 2 MiB.

The storage protocol also accepts `ping` with empty input and returns
`{"ready":true}` in its normal correlated reply. It is non-mutating and served
only after normal service initialization. Runtime preparation uses this simple
liveness exchange; it does not run synthetic write probes or background checks.

The service listener uses Invocation's guarded
[stale-socket recovery](../invocation/README.md#owned-unix-listener-recovery).
Recovery changes only eligible abandoned socket entries, not the database.
Shared client transport failures retain structural stage/correlation facts,
native I/O or JSON decode location, socket and frame sizes through Reporting.
Request and reply bodies are not copied into these new diagnostics. Diagnostic
recording does not retry the exchange or decide whether an operation committed.

Run `cargo test --locked --manifest-path components/error/Cargo.toml`. For the real socket
acceptance harness, build Error, Invocation's `mrc-observe`, and Reporting's
`failed_attempts` example into one shared Cargo target directory, then run:

```sh
python3 components/error/tests/error_chain.py /absolute/target/debug/mrc-error /absolute/target/debug/mrc-observe /absolute/target/debug/examples/failed_attempts
```

Additional public acceptance harnesses, using only temporary synthetic resources:

```sh
python3 components/error/tests/runtime_chain.py /absolute/target/debug
python3 components/error/tests/retention_acceptance.py /absolute/target/debug
python3 components/error/tests/runtime_boundaries.py /absolute/target/debug
python3 components/error/tests/host_adapter_boundaries.py /absolute/target/debug
```

`runtime_boundaries.py` additionally requires current Turn and Runtime Gate binaries.
It retrieves real provider stream/HTTP-body failures and tool-process spawn,
timeout and cleanup failures through the public archive interface. It checks
native evidence, response correlation, explicit uncertainty, linked primary and
cleanup records, source completeness and credential exclusion without relying on
client output. The Linux cleanup fixture owns an escaped pipe-holding descendant;
the harness explicitly terminates it and checks it is no longer live.
Stalled response tests also check that Turn timeout/cancellation retains the
observed response metadata and explicitly relates an existing HTTP report.
Interrupted body attachments remain incomplete; the tests do not infer EOF or
successful evidence completion from local cancellation.

`host_adapter_boundaries.py` requires current Host, Host client and Goal tool
binaries in addition to Error and `mrc-observe`. It checks an oversized Host
reply, complete versus interrupted process products, linked Host Queue storage
failures, and an acknowledgement write failure after admission. Reconstruction
uses public Error retrieval, not client output. Test stores and service logs are
retained in the printed private directory; services and fixture children stop
before the harness exits.

Exact append resubmission at an occupied range is idempotent. A report header
repeated at a new physical byte location is an identity conflict, even if its
header bytes match: it would otherwise create ambiguous attachment ownership.
Both raw occurrences remain retrievable. Derived indexes can be rebuilt through
`Store::rebuild_indexes()` from bounded pages of original chunks in receipt order;
tests verify that report pagination and evidence bytes survive reconstruction.

The selected service socket parent must be a private directory owned by the
service user. Database opens reject symlinks; managed files must be regular files.
Transaction errors preserve the primary error and any separate rollback failure.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

## Public query results

The five read operations use Wire's `error_store` query-result types and generated
schemas, shared with `mrc-tool-error`. Discovery publishes operation-indexed
result schemas; `invoke` also describes the typed success product. The client
validates complete structures, nested report/evidence contracts, requested IDs,
pagination and byte ranges before publishing a successful query result.
Malformed acquired products fail explicitly; they are not repaired or retried.

These types do not change archive storage or evidence semantics. Null settlement
is distinct from settled process facts. Attachment `report_complete` describes
valid retention of all emitted bytes, not whether its original source completed;
consult the original `end.source_complete` and `end.ended_by` separately.
