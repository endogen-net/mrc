# Persistent MRC session, transport v2 — 16 November 2026

Normal use is one authenticated connection, a subscription for each open goal,
then repeated prompts and streamed output. Silence is not a runtime failure.
Routine recovery is internal; no per-prompt handshake, preflight or unknown-outcome
confirmation is part of the normal interface.

Install the coordinated backend and Android update. Authentication remains Gateway
v2 (TLS 1.3 and exporter-bound OPAQUE); transport is `mrc-session` **2** and Host is
**36**. Rebuild all backend components against the updated wire crate. IP, port,
phrase and existing route settings remain valid. Older transports are rejected.

## Session operations

Frames are strict JSON objects followed by LF. Each carries a fresh outer UUID
`id`, welcome `epoch` and `op`. The native submission identity inside `frame` is
separate and stays unchanged during recovery.

| Operation | Fields | Behavior |
| --- | --- | --- |
| `ping` | none | `pong`; no native service call |
| `call` | `route`, `frame` | Correlated `reply.frame` or `error` |
| `subscribe` | `session_id`, `receiver_id`, `cursor` (default 0) | `ready`, then pushed output |
| `ack` | `stream_id`, `cursor` | Cumulative output acknowledgement, no reply |
| `confirm` | `request_id` | Native receipt committed on phone, no reply |
| `stop` | `stream_id` | Stops the subscription and collector; replies `stopped` |
| `stream` | `route`, `frame` | Generic native stream; not the Android goal-output path |

Example welcome:

```json
{"type":"welcome","protocol":"mrc-gateway","version":2,"epoch":"GATEWAY_UUID","transport":"mrc-session","transport_version":2,"max_frame":41943040}
```

`error` contains `id`, `code`, `forwarded`. Forwarded means an effect is possible,
not that it succeeded. For recoverable submissions it covers **all unresolved
attempts of that identity**, not just the latest connection. Delivery intent is
synced before writing native bytes; later connect or storage failures cannot
erase earlier uncertainty, including after restart. Receipts without a delivery
marker are conservatively uncertain. If a later native failure cannot resolve
an earlier possible delivery, `submission_outcome_unresolved` carries
`forwarded: true` and the unmodified failure in `native_reply`.
Native failures otherwise remain native replies; runtime products
now also expose `failure: {code, uncertain}` when applicable. Definite rejection
restores the unsent text and shows a short inline explanation.

A one-shot native EOF ends only that call. Independent input, control replies and
output delivery prevent a slow display from blocking replies or heartbeats.
Native frames are bounded to 36 MiB, outer frames to 40 MiB, with at most 32 active
logical channels per authenticated session. Independently, Gateway admits at most
256 outstanding native owners (including identical-call waiters) and 256 output
collectors. Native owners keep their slots until settlement even after a phone
stops waiting or disconnects. Live-only collectors release theirs on disconnect;
opt-in replay collectors keep theirs until stopped or failed and are shared
across reconnections. Exhaustion rejects new work with
`native_capacity_unavailable` or `collector_capacity_unavailable`, without
forwarding it. A recovery capacity rejection remains uncertain about earlier
attempts. These concurrency limits do not cancel work or impose model-work
lifetimes. Native connect/write/reply deadlines
are 10/20/120 seconds. These are not model-response or output-idle deadlines.
Android pings every 30 seconds and detects a silent transport after roughly
90–120 seconds; Gateway times out after 120 seconds without a client frame.

## Recovering prompt admission

Before submission, Android saves the original command and request ID. Gateway
persists the native request for `runtime_submit_goal` and `runtime_consolidate_goal`
and runs the native call independently of the phone socket. A duplicate native
ID with the same frame joins that call or receives its saved successful reply.
Reusing an ID with different content fails explicitly.

When acknowledgement is missing, Android reconciles only that request. It first
uses local receipts and positive Host evidence. If neither proves admission, new
v2 requests can repeat the original submission identity. Host 36 persists an
identity and SHA-256 fingerprint atomically with enqueue: identical retries cannot
enqueue a second unit; different content conflicts. Runtime preparation uses a
cross-process lock through receiver setup and failure cleanup to prevent overlap
between a surviving native process and its replacement.

Completed Host identities move from the hot scheduler into small files in
`scheduler_file.with_extension("admissions")`. Preserve this directory alongside
the scheduler. It contains session IDs and fingerprints, not prompt text. A missing
or unreadable receipt is not treated as proof of non-delivery when it is an I/O
error. Historical Inspect can report a retired unit with no execution result:
that proves admission, not successful execution or publication. Recovery is
at-most-once admission of a stable identity, not an exactly-once guarantee for
external effects after a runtime crash.

After recording acceptance, Android sends `confirm` so Gateway can remove its
full native request/reply receipt. Confirm and duplicate calls use the same lock.
Host admission records remain. Unconfirmed Gateway receipts remain for recovery;
protect these private files because native requests may contain prompt text.

Pre-v2 uncertain commands are never made replayable retroactively. Positive
receipts can still resolve them. Otherwise the old UI pending item is archived
into Diagnostics and the native journal retains its evidence; it does not block
new prompts or require an acknowledgement button.

## Stream ownership, cursors and storage

Gateway creates a stable `phone.<hash>` Broker receiver per journal UUID and
runtime session, selecting diagnostic, error, warning, text, result, lifecycle
and data records. Attach precedes registration. Initial Host inspection can find
one complete receiver for an invocation already running at attachment time;
unsupported layouts still fail clearly. There is no periodic discovery or
per-prompt Host readiness check.

### Default: live-only (`output_replay: false` or omitted)

The collector belongs to the phone subscription. Disconnect or `stop` drops its
native attachments and their temporary backlogs. Gateway does not create or open
output journals and never replays old retained output. Existing journals remain
untouched. Reconnect attaches for new output; records produced while disconnected
are not recovered through this stream. Durable prompt receipts and request recovery
are separate and remain enabled.

`ready` includes `output_replay: false` and the phone's supplied cursor. Each live
`data` frame has `id`, a monotonically increasing delivery-token `cursor`, and the
unchanged native `record`. Live cursors continue from the supplied token, including
after Gateway restart; they are not byte offsets into old output files. At most
eight records await ACK. Android can keep its saved history and commit/ACK path
without a client upgrade. No historical cursor validation or reset is performed
in live-only mode. This setting does not disable Android's own history restoration
or change its UI rendering; it prevents the additional Gateway backlog replay.

### Optional retention and replay (`output_replay: true`)

Set this boolean in `gateway.json` and restart Gateway, or pass `--output-replay`
to the setup helper for a new configuration. Only in this mode do collectors
belong to Gateway, independent of the phone connection. They continue saving
records during phone disconnection. `ready` includes `output_replay: true`.

Recoverable transport/attachment unavailability in either mode
retries independently with 1–15 second backoff, without tearing down TLS.
Invalid subscriptions, missing routes, invalid native replies, and other permanent
failures return the original error code rather than retrying indefinitely.
`stream_state {id, live}` (with `code` while initially recovering)
reports recovery or readiness. Real transport loss uses Android's 1–30 second
reconnect backoff. A stable connection resets that backoff.

With replay enabled, output is appended and synced to segmented Gateway files before delivery. Each
`data` frame has `id`, a monotonically increasing byte `cursor`, and the existing
native `record`. At most eight records per subscription await acknowledgement.
Android commits the record and cursor to its own private output store before ACK;
UI rendering is downstream of this commit. A restored process rebuilds recent
A/T/diagnostic views from saved records, then resumes after its durable cursor.
Duplicate cursors are ignored. T uses the independent CLI-style formatter, including
tool/shell diagnostics and colors, even when another view or goal is selected.

Segments rotate near 1 MiB (one large record can exceed that). Gateway retains at
least two recent segments and never evicts unread segments to meet a display cap.
Phone storage retains two recent segments; the visible transcript is still
bounded. Display clipping is recorded once in optional Diagnostics, not as repeated
conversation warnings. Incomplete append tails are repaired on reopen. A cursor
outside retained history yields `output_cursor_expired`; Android resets its local
cursor/history and adds one honest history-reset marker. Storage failure is not
reported as successful delivery. Re-enabling replay after using live-only mode
can require this reset, since live delivery tokens are not journal offsets.

Broker live attachments now use private temporary disk backlogs instead of a
16-record lag failure. Drained backlogs are reclaimed on the next write. These
buffers are not a persistent Broker replay protocol. Stable phone registrations
are left available for reuse; transient runtime collections are released only
when exact ownership and settled Host state permit it. Failed cleanup retries and
cannot permanently prevent later receipts from being cleaned.

## UI and lifecycle

The app owns the connection while its process lives. Page navigation, Activity
pause and switching or hiding goals do not intentionally disconnect it. Open
hidden goals keep receiving. There is no foreground service or wake lock.

Send means send the entered text. There is no draft lock or unknown-outcome menu.
The unsent editor buffer remains editable. Goal tabs are steady, the indicator
reflects usable transport/output, and routine recovery does not open a modal or
append warning messages to the transcript. Existing connection settings and
optional Diagnostics remain available. Missing session, configuration and actual
rejection remain visible; arbitrary alternate paths are not invented.

## Operational boundaries

Gateway state defaults to `key_phrase_file.with_extension("gateway-state")`.
Optional `state_directory` must be an absolute path on persistent writable storage.
It is private and single-owner locked. Do not delete this state, the phone journal
or Host admissions to troubleshoot ordinary reconnection.

Saved phone output and submission receipts survive process recreation in both
modes; Gateway output journals are only used with `output_replay: true`. Gateway cannot
capture records while Gateway/Broker are down, and cannot reconstruct diagnostics
produced before first attachment. Existing Latest recorded answer remains an
explicit State read, not an invented transcript. Host scheduler interruptions
retain their existing administrative semantics; this update does not silently
restart arbitrary interrupted model work.

Phone network changes and OS suspension may still break sockets. Recovery covers
normal phone outages for prompt receipts, and for output only when replay is
enabled and the host collector remains alive. It cannot promise
continuous network availability or recovery of every external effect. Disk usage
for unread output grows during long outages only with replay enabled; disk-full
is a real storage failure. Systemd's Gateway connection logs are separate from
these output journals and are not forwarded as a connection-log replay.
