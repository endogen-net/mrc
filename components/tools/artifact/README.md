# Artifact retrieval tool

`mrc-tool-artifact` exposes `artifact_retrieve` and `artifact_retrieve_many` as ordinary explicitly selected
tools. It forwards these read-only operations through Execute's generic runtime
adapter and Gate to the registered `artifact` target. Artifact and its store can
remain on Run's local host while this tool and Execute run remotely. The tool has
no direct store access, allocation, ingestion, indexing, or retention policy.

Install `mrc-tool-artifact` and `mrc-runtime-invoke` on the execution host. Include
the tool binary in the selected tool profile and supply a trusted Gate route for
`artifact` (`execution.runtime.gate_sockets.artifact`, execution-host socket path).
Gate must register the local Artifact executable with `invoke`. The model supplies
the explicit retrieval arguments in Run's retained-result reference; paths belong
to the Artifact host, not the execution host. No SSH behavior belongs in this tool.

`default-tools` includes this adapter. Custom/remote profiles must add it explicitly
when retained-result retrieval is wanted. Upgrade Run, Execute, Artifact and the
adapter together. Selecting the adapter exposes both operations, including in
ordinary `default-custom`; profiles that omit it still expose neither operation.
Saving profiles does not start tunnels or services.

## Connect an existing custom profile

Retaining results in Artifact and exposing retrieval are separate selections. All
three must be present for usable older-result references:

1. The runtime selects `execution.artifact` with the intended Artifact executable
   and store root, so original tool exchanges are retained.
2. The selected tool profile includes `/absolute/bin/mrc-tool-artifact` in
   `tool_binaries` (an empty per-tool configuration is sufficient).
3. The runtime's `execution.runtime.gate_sockets.artifact` points to an explicitly
   configured Gate whose `artifact` target invokes that Artifact executable on
   the store host. Execute supplies the Gate binding to the tool.

Read and replace the named runtime/tool documents with Setup's public
`profile_get` / `profile_replace` and `tool_profile_get` / `tool_profile_replace`
operations, using the returned revisions. Preserve other tools, settings and
metadata. Do not replace an existing custom/remote route by guessing a local one.
Saving configuration does not reload Gate; if its target needs changing, the
operator manages that service separately. Verify discovery with Execute and a
bounded read through the configured Gate, not just socket/file existence.

Run defaults to a 96 KiB window for full tool results. The model sees each
fresh result in full at least once. After a result leaves that window, its
position carries a retrieval reference or an explicit indication that no
reference was supplied. When the call leaves the outer interaction window
(128 calls by default), its result and references leave automatic input with
it. Run preserves the original evidence independently of which retrieval
tools are exposed.

Use `reference.retrieve_response` for the retained tool reply. A shell reply
can contain an excerpt. When present, `reference.retrieve_stdout` and
`reference.retrieve_stderr` address the captured byte streams directly.
For a single range, read `encoding` before interpreting `data`. The tool
returns valid UTF-8 as text and binary ranges as base64. Advance by
`bytes_read`, including when a range ends inside a multibyte character.

`tests/components/run/artifact_window.rs` uses a one-byte budget and 34 real
command results to exercise fresh batches, older references and original
evidence. The test without a selected retrieval tool also reads the captured
stream through the native Artifact contract.

## Batch retrieval

Copy two existing `reference.retrieve_response` objects directly into `items` in
one `artifact_retrieve_many` call. For example (synthetic reference values):

```json
{
  "items": [
    {"store_root":"/srv/artifacts","artifact_id":"00000000-0000-4000-8000-000000000001","relative_path":"tool-calls/001/protocol.stdout","offset":0,"max_bytes":4096},
    {"store_root":"/srv/artifacts","artifact_id":"00000000-0000-4000-8000-000000000002","relative_path":"tool-calls/002/protocol.stdout","offset":0,"max_bytes":4096}
  ]
}
```

The result has `complete`, `requested_items` and an ordered `items` array. Each
item identifies `position` (zero-based), `artifact_id`, `offset`, `bytes_read`,
`eof`, `truncated`, `encoding`, `data` and `read_error`. UTF-8 is returned directly
as a JSON string; otherwise decode the exact `base64`. An empty successful file
has `data: ""`, `bytes_read: 0`, `eof: true` and `read_error: null`.

When a file is missing or unreadable, `complete` is false and that item's
`read_error` contains `code`, `message` and native `facts`; unread ranges use null
`data`, `encoding` and `eof`. Successful siblings remain available. A partial read
can include bytes together with an error. For a bounded page, `truncated: true`
and `eof: false` mean more data remains; continue from `offset + bytes_read`.
Neither the `complete` flag nor a successful empty string is proof of complete
file retention. Transport failures, malformed products and cancellation follow
the existing operation-level failure rules, not a successful empty `items` list.

Limits are 1–16 ranges with the existing 4,096-byte per-range maximum (64 KiB raw
payload); existing framed response limits also include JSON escaping and metadata.
Duplicates and order are preserved. The exact requested object is returned, whether
it is a protocol response or an explicitly referenced content file. Native Artifact
single reads retain their base64 contract.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).
