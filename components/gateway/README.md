# MRC Gateway

Gateway carries native requests and Broker output over one persistent,
authenticated TLS connection. Authenticate once, subscribe to output, then send
and receive repeatedly. A native one-shot EOF ends that call, not the connection.

Gateway does not execute model work, interpret prompts or own runtime state.
It forwards native calls and composes a narrow CLI-style Broker subscription.
Host owns durable admission deduplication; Gateway retains admission receipts
and, optionally, output. Clients own prompt composition and presentation.

## Build and run

The project's `make` builds Gateway, and `make install` copies its executable.
Configure and start Gateway separately. For Gateway alone:

```sh
cargo build --locked --manifest-path components/gateway/Cargo.toml
```

Supply a deployment-specific JSON configuration and a private phrase file, then run:

```sh
mrc-gateway /absolute/private/gateway/gateway.json
```

Gateway owns configuration and phrase validation; no separate setup script is
required. Provision the phrase through private input, never command-line
arguments or shell history. Keep directories private (0700) and configuration
and secret files owner-only (0600); do not overwrite existing deployment data
without an explicit decision. Neither the phrase nor configuration belongs in a
source archive. Backend services are configured and started separately.

```json
{
  "bind": "127.0.0.1:17340",
  "key_phrase_file": "/absolute/private/gateway/key-phrase",
  "routes": {
    "host": "/absolute/private/host.sock",
    "broker": "/absolute/private/broker.sock",
    "invoke": "/absolute/private/gate.sock"
  }
}
```

Routes are a nonempty map of at most 128 names (`[A-Za-z0-9_.-]`, 1–128 bytes)
to absolute Unix socket paths, at most 107 bytes. Clients cannot supply socket
paths, executable paths or discovery/fallback scans. **Exposing a route authorizes
authenticated phrase holders to use that service's full native API.** Select
routes and Gate configuration accordingly; a route is not an operation-level
sandbox. Native OS permissions and component authorization still apply.

Optional `state_directory` must be an absolute path on persistent writable
storage. It defaults to `key_phrase_file.with_extension("gateway-state")` and is
private and single-owner locked. Preserve this state and Host admission records:
receipts can contain prompt text and are needed to resolve uncertain submissions.

### Deployment ownership

Gateway defines its native inputs and lifecycle, not a service-manager recipe.
Choose foreground execution or a supervisor appropriate to the deployment;
installation does not configure, enable or restart services. A separate setup
script or platform-specific service template would duplicate configuration rules
or encode assumptions that do not belong to Gateway.

An optional SSH TCP forward is an independent process: Gateway does not create
or supervise tunnels. Forward the encrypted stream unchanged; a relay needs no
Gateway phrase or TLS key. Manage tunnel startup, reconnect and shutdown
explicitly without restarting hosted work on tunnel failure. Establish SSH
host-key trust independently, restrict forwarding credentials to the required
listener, and configure firewall exposure deliberately. Listener availability
alone does not prove external reachability or successful authentication.

## Output retention

**Output is live-only by default.** With `"output_replay": false` or the setting
omitted, Gateway forwards output without journaling it, collecting it while
disconnected, or replaying old output on reconnect. Existing journals remain
untouched and are not opened. Disconnect releases the subscription's native
attachments and temporary backlogs; reconnect attaches for new output. Admission
receipts and recovery remain enabled independently of output retention.

Set `"output_replay": true` in `gateway.json` and restart Gateway to enable
Gateway-owned collectors and segmented output journals. Collectors then survive client
disconnection and resume delivery after the committed cursor. Disabling replay
deletes neither admission receipts nor old journals.

Gateway cannot capture output while Gateway/Broker are down or reconstruct
records produced before attachment. A latest recorded answer is a separate State
read, not reconstructed transport history. With replay enabled, unread output
can grow during long outages; disk-full is a real storage failure.

## Authentication protocol

User-facing connection settings are IP address, port and a shared key phrase.
Authentication is Gateway v2 over TLS 1.3, followed by `mrc-session` transport v2.
Unsupported transports are rejected without fallback.

TLS has a fresh self-signed server identity generated in memory at startup.
Clients need not validate a PKI chain, DNS name or imported certificate, but must
verify the TLS handshake signature normally. The connection is **provisional**:
no backend access, requests, application credentials or success indication until
OPAQUE authenticates the peer. Never use a general-purpose insecure TLS mode or
fall back to plaintext, a plain password or unbound OPAQUE.

OPAQUE uses RFC 9807 through pinned `opaque-ke` 4.0.1. The fixed suite is:

- OPRF: ristretto255-SHA512 (RFC 9497); AKE: TripleDH with Ristretto255.
- Hash, HKDF and HMAC: SHA-512.
- KSF: Argon2id v0x13, memory 19456 KiB, iterations 2, parallelism 1, output
  64 bytes, salt sixteen zero bytes. The `opaque-ke` Argon2 adapter receives the
  OPRF result, not the raw phrase. Parameters are not negotiated.
- Client identity and server credential identifier: UTF-8 `mrc-gateway/2/client`.
- Server identity: UTF-8 `mrc-gateway/2/server`.
- Phrase: exact UTF-8 without normalization/trimming, 16–1024 bytes and no Unicode
  control characters. The private phrase file permits one trailing LF/CRLF,
  removed before registration. Use a strong unique random phrase.

Gateway registers locally at startup using the phrase and fresh random
`ServerSetup`, with the same identities and Argon2 parameters as login. No
network enrollment or persisted client identity is required. Restarting with
the same phrase requires no client configuration change.

Bind OPAQUE to TLS using RFC 9266 `tls-exporter`: export exactly 32 bytes with
ASCII label `EXPORTER-Channel-Binding` and empty context. OPAQUE's context is:

```text
UTF8("mrc-gateway/2/opaque-ristretto255-sha512-argon2id-v1") || 0x00 || tls_exporter_32
```

Supply this context to `ServerLogin::start`, `ServerLogin::finish` and
`ClientLogin::finish`, and the fixed identities to registration/login finish
operations. Without exporter binding, a TLS-terminating attacker could relay
OPAQUE. A TLS provider without keying-material export cannot support this
protocol; never omit the binding. An SSH byte-relay tunnel does not alter it.

Authentication uses strict LF-delimited JSON frames, at most 4096 bytes including
LF, with one 10-second deadline for the entire exchange including writes after
TLS. OPAQUE fields use RFC 4648 standard padded base64 of library binary
serialization. Exact binary sizes are KE1 96, KE2 320 and KE3 64 bytes. Duplicate
keys and extra fields are rejected.

1. Client generates a fresh OPAQUE `CredentialRequest`:

   ```json
   {"protocol":"mrc-gateway","version":2,"suite":"opaque-ristretto255-sha512-argon2id-v1","ke1":"BASE64_CREDENTIAL_REQUEST"}
   ```

2. Gateway returns `CredentialResponse`:

   ```json
   {"protocol":"mrc-gateway","version":2,"suite":"opaque-ristretto255-sha512-argon2id-v1","ke2":"BASE64_CREDENTIAL_RESPONSE"}
   ```

3. Client validates protocol/version/suite and finishes OPAQUE with its phrase,
   exporter context, identities and Argon2 parameters, authenticating the server.
   Wrong phrases, modified KE2 or mismatched context must abort without an
   application request. Send `CredentialFinalization`:

   ```json
   {"ke3":"BASE64_CREDENTIAL_FINALIZATION"}
   ```

4. Gateway verifies KE3 before admitting the client and sending:

   ```json
   {"type":"welcome","protocol":"mrc-gateway","version":2,"epoch":"GATEWAY_UUID","transport":"mrc-session","transport_version":2,"max_frame":41943040}
   ```

Only then use session operations. TLS protects records; OPAQUE keys do not drive
a second application cipher. Early data, TLS resumption and TLS 1.2 are disabled.
Every connection authenticates freshly. Failure closes that connection before
backend access; there is no automatic password retry. Weak phrases remain
vulnerable to online guesses.

`src/auth_tests.rs` provides a Rust client reference covering TLS signature
checking, exporter binding, wrong phrases, replay and a TLS-terminating relay.
[The authentication fixture](../../tests/components/gateway/fixtures/auth-v2.json)
contains deterministic test-only interoperability material,
not deployment secrets. Library audits are not an audit of this integration;
independent security and client interoperability review remain necessary.

## Session protocol

Frames are strict JSON objects followed by LF. Each carries a fresh outer UUID
`id`, the welcome `epoch` and `op`. A native submission identity inside `frame`
is separate and remains unchanged during admission recovery.

| Operation | Fields | Behavior |
| --- | --- | --- |
| `ping` | none | `pong`; no native service call |
| `call` | `route`, `frame` | Correlated `reply.frame` or `error` |
| `subscribe` | `session_id`, `receiver_id`, `cursor` (default 0) | `ready`, then pushed output |
| `ack` | `stream_id`, `cursor` | Cumulative output acknowledgement, no reply |
| `confirm` | `request_id` | Client committed the native receipt, no reply |
| `stop` | `stream_id` | Stops subscription and collector; replies `stopped` |
| `stream` | `route`, `frame` | Generic native stream |

`error` includes `id`, `code` and `forwarded`. Forwarded means an effect is
possible, not successful. For recoverable submissions it covers all unresolved
attempts of that identity. Delivery intent is synced before native writes;
later failures cannot erase earlier uncertainty, including after restart.
Receipts without a delivery marker are conservatively uncertain. If a native
failure cannot resolve earlier possible delivery, `submission_outcome_unresolved`
has `forwarded: true` and the unmodified failure in `native_reply`. Other native
failures remain native replies; applicable runtime products expose
`failure: {code, uncertain}`.

Independent input, control replies and output delivery keep slow consumers from
blocking replies or heartbeats. Limits are eight pending-auth slots, eight
authenticated sessions, 32 logical channels per session, 36 MiB native frames
and 40 MiB wrapped frames. Gateway permits 256 outstanding native owners
(including identical-call waiters) and 256 output collectors. Owners retain slots
until settlement even after disconnect. Capacity exhaustion returns
`native_capacity_unavailable` or `collector_capacity_unavailable` without new
forwarding; rejection during recovery does not resolve earlier uncertainty.

Native connect/write/reply deadlines are 10/20/120 seconds, not model-work or
output-idle deadlines. Gateway closes a session after 120 seconds without a
client frame; clients must send heartbeats even when model output is quiet.
These transport limits do not cancel model work.

### Admission recovery

Clients must save the original command and native request ID before submission.
Gateway persists `runtime_submit_goal` and `runtime_consolidate_goal` requests
and runs native calls independently of the network socket. An identical ID/frame
joins the existing call or receives its saved successful reply; different
content with the same ID conflicts.

Host atomically persists admission identity and a SHA-256 fingerprint with
enqueue. Recovery of a supported stable identity must preserve its original
frame: identical retries cannot enqueue another unit, while different content
conflicts. This is a specific admission-recovery contract, not permission to
replay arbitrary uncertain operations. Runtime preparation holds a cross-process
lock through receiver setup and failure cleanup.

Completed Host admission identities reside in
`scheduler_file.with_extension("admissions")`; preserve it alongside the
scheduler. It contains session IDs and fingerprints, not prompt text. A retired
unit can prove admission without proving execution or publication. Missing or
unreadable receipts due to I/O errors are not proof of non-delivery. Stable
identity recovery provides at-most-once admission, not exactly-once external
effects after a crash. Requests without that recovery contract must not be
replayed merely because their outcome is unknown.

After committing acceptance locally, clients send `confirm`, allowing Gateway
to remove its full request/reply receipt under the same lock used by duplicate
calls. Host admission records remain. Unconfirmed Gateway receipts remain for
recovery and must be protected as private data.

### Output ownership and cursors

Gateway creates a stable `phone.<hash>` Broker receiver per journal UUID and
runtime session for diagnostic, error, warning, text, result, lifecycle and data
records. Attach precedes registration. Initial Host inspection can find one
complete receiver for an invocation already running at attachment time;
unsupported layouts fail explicitly. There is no periodic discovery or
per-prompt readiness scan.

`ready` reports `output_replay` and the starting cursor. Each `data` frame has
`id`, `cursor` and the unchanged native `record`. At most eight records await
cumulative acknowledgement. Clients should commit records and cursors before
ACK, independently of display rendering, and ignore duplicate cursors.

In live-only mode cursors are monotonically increasing delivery tokens continuing
from the supplied token, including after restart. They do not address historical
files and receive no historical validation or reset.

With replay enabled, collectors belong to Gateway and are shared across
reconnections. Output is appended and synced before delivery; cursors are byte
offsets. Segments rotate near 1 MiB (a large record can exceed this). At least two
recent segments are retained; unread segments are not evicted to satisfy a
display cap. Incomplete append tails are repaired on reopen. A cursor outside
retained history returns `output_cursor_expired`, requiring an explicit client
history reset. Re-enabling replay after live-only mode can require this reset
because delivery tokens are not journal offsets. Storage failure is never
reported as successful delivery.

Recoverable attachment/transport unavailability retries with 1–15 second backoff
without tearing down TLS. Invalid subscriptions, missing routes, invalid native
replies and other permanent failures preserve their error codes. `stream_state
{id, live}` (with `code` while initially recovering) reports recovery/readiness.

Broker live attachments use temporary disk backlogs, not persistent Broker
replay. Drained backlogs are reclaimed on the next write. Stable phone
registrations remain reusable; transient runtime collections are released only
when exact ownership and settled Host state permit. Cleanup failure remains
retryable rather than blocking later receipt cleanup permanently.

## Operational boundaries and verification

Closing Gateway sends no cancellation request. Host scheduler interruptions
retain their administrative semantics; reconnection does not restart arbitrary
interrupted model work. Network changes and OS suspension can break sockets.
Receipt recovery does not promise continuous availability or recovery of every
external effect.

SIGINT or SIGTERM stops the listener and closes transports, allowing up to 25
seconds for transport cleanup before aborting remaining connection tasks. Allow
for that window when configuring a supervisor. This does not certify that native
work stopped or resolve uncertain effects; inspect the native owner and retained
admission receipts, and never automatically replay uncertain mutations.

Gateway connection diagnostics are safe stderr JSON, not MRC Error records or
output-journal replay. Payloads and phrases are not logged. Capture, retention
and rotation belong to the chosen deployment environment. Downstream components
retain their own native reporting.

Check connectivity with authentication, ping and a read-only native operation;
do not submit model work merely to test routing. Transport probes do not establish
live-provider or deployed-client acceptance.

From the repository root:

```sh
cargo test --locked --manifest-path components/gateway/Cargo.toml
```

Session fixtures use local sockets. Android and deployed clients require separate
interoperability checks.
