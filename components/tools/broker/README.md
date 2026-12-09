# Broker endpoint tools

`mrc-tool-broker` exposes **endpoint_list**, **endpoint_inspect**, **endpoint_read**,
and **endpoint_read_collection**. All are read-only. `mrc-broker-client` is the
bounded service-protocol client behind Gate:

```text
Execute -> mrc-tool-broker -> mrc-runtime-invoke -> Gate
        -> mrc-broker-client -> Broker control interface
```

Gate and Execute's routing remain generic. Broker owns endpoint facts; neither
executable opens receivers, changes registrations, reads private Broker files, or
reconstructs ownership from socket names. Wire owns public request/result shapes.
The client is not a general Broker administration proxy.

## Configuration

Build with `cargo build --manifest-path components/tools/broker/Cargo.toml --locked` or the
repository Makefile. The normal install includes both executables.

Gate's trusted target configuration:

```json
"targets": {
  "broker": {
    "command": "/usr/local/bin/mrc-broker-client",
    "args": ["invoke"],
    "cwd": null
  }
}
```

Execute configuration (merge into the existing configuration):

```json
{
  "paths": ["/usr/local/bin/mrc-tool-broker"],
  "runtime": {"gate_sockets": {"broker": "/absolute/path/to/gate.sock"}},
  "tool_config": {
    "/usr/local/bin/mrc-tool-broker": {
      "broker": {
        "broker_socket_path": "/absolute/path/to/broker/control.sock",
        "timeout_seconds": 10,
        "read_limits": {"duration_seconds": 30, "max_records": 128, "max_bytes": 1048576}
      }
    }
  }
}
```

Socket paths belong to trusted configuration, not model arguments. The Broker
path is interpreted on the client/Gate machine. Use the deployment's real paths;
the paths above are placeholders. No installed or personal config is edited.

For direct tool invocation, config contains the same `broker` binding plus
`runtime_gate: {"socket_path": "…", "adapter_binary": "/usr/local/bin/mrc-runtime-invoke"}`.
The direct client takes only the `broker` binding's contents as config.
Both implement `describe --json`; tool `describe_tools` needs no services.

## Operations and meaning

- `endpoint_list {}` returns declared endpoint IDs from this Broker, subject to
  the service reply byte bound rather than a fixed endpoint-count cap.
  It is not an inventory of all runtime sockets. Inspect an ID separately; these
  are independent snapshots, so deletion between list and inspect is `not_found`.
- `endpoint_inspect {"target_id":"receiver"}` returns the producer ingress path,
  deletion intent, local listener readiness, consumer attachment availability,
  optional advertisement intent (Host address, selection, scope), and bounded SSH
  export facts (ID, remote path, local forward-process alive observation).

`socket_path` is **producer ingress**, not something consumers connect to in
order to read output. `attach_available` describes the existing Broker Attach
operation on its **control socket**, not a guarantee that output will arrive.
An ingress listener can be degraded while its fanout subscription remains
available. Inspection never repairs a listener as a side effect.

Advertisement is **desired configuration**, not proof of current Host presence.
No stale cached registration reference is presented as live status. Scope means
applicability, not exclusive ownership: `all` is shared; goal/activity scopes
carry explicit IDs, but do not reveal already-admitted activities' frozen targets.
SSH process liveness does not establish remote socket health. No credentials,
SSH configuration files, arbitrary process output or private internal dumps are
returned.

Service replies are bounded to 128 KiB; inspection and attachment setup have a
1–300 second deadline (10 default). Invalid framing, duplicate keys, mismatched replies, size limits,
timeout and transport failures remain explicit errors. No automatic retry/replay.
Required query results use the normal component product exchange, including
hosted `result_delivery:"targets"`; optional diagnostics use selected outputs.

## Bounded live reads

```json
{"target_id":"receiver", "limits":{"duration_seconds":5,"max_records":32,"max_bytes":65536}}
```

`endpoint_read` uses Broker's existing Attach operation on the **control socket**.
It never connects as a consumer to producer ingress. All three bounds are required;
they cannot exceed trusted `config.read_limits` ceilings. Omitted configuration
ceilings default to 30 seconds, 128 records and 1 MiB. Hard maxima are 300 seconds,
1024 records and 1 MiB. Duration begins after a validated attachment response;
setup has its own timeout. Gate's enclosing deadline includes both and delivery.

The result is `{"type":"read","read":{"target_id":...,"records":[...],
"bytes_read":...,"end_reason":...}}`. Records are complete validated native
`mrc-output` envelopes, preserving their trace IDs, surfaces and selected values.
No goal ID is invented from a socket, endpoint scope or trace alone.

Stop reasons are `deadline`, `record_limit`, `byte_limit`, `disconnected`,
`malformed_record`, and `transport_error`. These are observation outcomes, not
activity outcomes. In particular, quiet deadline expiry does not prove inactivity;
a disconnect may be Broker shutdown, target loss, or slow-consumer eviction and
is **not** a successful activity-completion signal. Records already read survive
those outcomes. `bytes_read` counts consumed stream bytes including LF and any
invalid or incomplete trailing frame, not the attachment reply. Incomplete frames
are never returned as records. At simultaneous record/byte exhaustion the record
limit takes precedence. Results are re-encoded JSON, not byte-for-byte capture.

EOF with an unfinished record also emits the native boundary observation through
ordinary Reporting/Invocation retention, with its target and observed record bytes.
The record evidence is explicitly incomplete; the unfinished bytes are not returned
as a valid Output record. A bounded service-reply capture likewise declares
`source_limit` and incomplete source coverage instead of claiming EOF. Normal
read deadlines, byte/record limits and EOF without a pending record do not become
error reports.

Every completion, error, deadline or cancellation closes the owned attachment.
Setup refusal/timeout is an exchange failure, not a successful empty observation.
Cancellation uses the existing nonzero/incomplete-product contract, not a normal
read result. No automatic retry or background reader is introduced.

Reads observe subsequent output only: **no replay, implicit endpoint creation,
registration changes, or joining an admitted activity by changing frozen targets**.
Large records may exceed the byte budget and be omitted honestly as `byte_limit`.
This does not add registration-health queries or arbitrary Broker mutations.

## Bounded retained collection reads

`endpoint_inspect` includes `collection` when collection was already enabled.
Use that exact `collection_id`, the endpoint ID, and a byte offset:

```json
{"target_id":"receiver","collection_id":"12345678-1234-4234-8234-123456789abc",
 "offset":0,"max_bytes":65536,"wait_ms":1000}
```

`endpoint_read_collection` calls Broker's public `ReadCollection` operation.
All input fields are required: `max_bytes` is 1–65536, `wait_ms` is 0–30000.
The existing trusted Broker socket configuration is reused; `read_limits` applies
only to live `endpoint_read` attachments. Collection waits are included in client
and Gate deadlines, in addition to the configured transport timeout.

The result has `type: "collection_read"`, `target_id`, `collection`, `offset`,
`next_offset`, and `data_base64`. Decode base64 and concatenate bytes in offset
order. Chunks can split JSON records or UTF-8 characters; decode text/records only
after reassembly. Pass `next_offset` for continuation. Repeating a range does not
consume it. The collection metadata preserves retained-byte, observed/dropped-record,
and stop facts (`limit` or `write_failed`); it does not assert completeness of an
interaction. An empty range or expired wait is **not execution settlement**.

This works for existing endpoint collections, not just those created by
`runtime_submit`. It never enables or replaces collection, attaches a live consumer,
creates an endpoint, or reads Broker's private files. Data not collected cannot be
recovered. Collection is a bounded process-lifetime prefix, not State history or
Error evidence. Restart keeps endpoint definitions but loses collection data and
requires explicit re-enabling. Disabling/deleting a collection also removes data.

Missing endpoints return `not_found`; disabled collection, changed collection ID,
invalid offset, and storage failure remain explicit `collection_disabled`,
`collection_changed`, `invalid_cursor`, and `collection_unavailable` failures,
respectively, with original service report references. No automatic retry,
recreation, cursor reset, or inference of Goal ownership is performed.

## Verification

```sh
cargo test --manifest-path components/wire/Cargo.toml --test tool_broker
cargo test --manifest-path components/tools/broker/Cargo.toml
cargo test --manifest-path components/broker/Cargo.toml
# Build tools/broker, broker, runtime-gate and execute into one CARGO_TARGET_DIR:
python3 tests/components/tools/broker/collection_reads.py --bins /absolute/target/debug
# After debug builds of Broker, Host, Gate, Execute (both binaries) and this tool:
python3 tests/integration/runtime/runtime-broker.py
sh tests/installation/make-install.sh
```

Acceptance uses isolated temporary services, including real Execute discovery,
Gate routing, scoped registrations, restart, selected result delivery and bad
service replies, bounded live reads, record framing, quiet deadlines, and cancellation
cleanup through Gate. The collection acceptance additionally checks byte-exact
Unicode reassembly across pages, Execute discovery/routing, non-consuming reads,
bounded waits/wakeup, loss facts, failure codes, input-injection rejection, and
restart loss without recreation. It does not use personal services, stores or
configuration.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).
