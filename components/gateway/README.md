# MRC Gateway

One persistent TLS/OPAQUE session carries Android requests and live Broker output.
Authenticate once, subscribe when opening a goal, then send and receive repeatedly.
Local native one-shot calls do not close the network connection.

**Install the full backend and Android update together.** Transport is `mrc-session` v2 and Host is v36;
authentication remains Gateway v2. Existing IP, port, phrase and route settings
remain valid. See [persistent-session contract](docs/PERSISTENT-SESSION.md) and
[authentication/protocol](docs/PROTOCOL.md).

Gateway does not execute model work, interpret prompts or own runtime state.
It forwards ordinary native calls and composes a narrow CLI-style Broker
subscription. Host now provides durable admission deduplication. Broker buffers live attachments
on disk, Gateway retains native receipts (and optionally output), and the phone owns prompt
composition, transcript presentation and quiet reconnect policy.

## Build and run

The project’s `make` builds Gateway, and `make install` copies its executable. Configure Gateway and enable its service separately.

For Gateway alone:

```sh
cargo build --locked --manifest-path components/gateway/Cargo.toml
```

Prepare a **new** private directory (the helper refuses overwrite):

```sh
python3 components/gateway/scripts/configure.py --directory /absolute/private/gateway \
  --bind 127.0.0.1:17340 \
  --route host=/absolute/private/host.sock \
  --route broker=/absolute/private/broker.sock \
  --route invoke=/absolute/private/gate.sock
mrc-gateway /absolute/private/gateway/gateway.json
```

The helper prompts privately for a phrase and confirmation, then stores it in
`key-phrase`. To reuse an existing phrase file, use `--phrase-stdin` with private
stdin redirection; never put a phrase in command-line arguments. Directories/files
use 0700/0600. Neither the phrase nor configuration belongs in a source archive.
Backend services are configured and started separately. Names are protocol routing
information, not extra user-facing authentication settings.

Configuration contains transport bindings and an optional absolute `state_directory`.
If omitted, it defaults to `key_phrase_file.with_extension("gateway-state")`; keep
this on persistent writable storage. The private directory is single-owner locked.
The existing configuration remains valid:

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

### Output retention and replay

**Output is live-only by default.** With `"output_replay": false` or the setting
omitted, Gateway forwards output to connected clients without journaling it,
collecting it while disconnected, or replaying old output on reconnect. Existing
output journals remain untouched and are not opened in this mode. Android's
already-saved history and durable prompt recovery are preserved.

Set `"output_replay": true` in `gateway.json` and restart Gateway to opt into
Gateway-owned collectors and segmented output journals. For a new configuration,
the setup helper also accepts `--output-replay`. The setting controls **both
storage and replay**. Output produced while disconnected is not recovered through
the stream when replay is off; Latest recorded answer remains a separate read.

Both modes keep cumulative acknowledgements and the eight-record delivery window.
Live cursors continue from the phone's saved token, rather than addressing retained
history. No Android transport upgrade is needed. This flag does not change
Android's own local-history restoration, rendering or goal-swipe behavior.

Routes are a nonempty map of at most 128 names (`[A-Za-z0-9_.-]`, 1–128 bytes)
to absolute Unix socket paths, at most 107 bytes. There are no client-supplied
socket paths, executable paths or discovery/fallback scans. **Exposing a route
authorizes authenticated phrase holders to use that service's full native API.**
Select routes and Gate configuration accordingly; a route is not an operation-level
sandbox. Native OS permissions and component authorization still apply. Do not
expose a service intended only for less-trusted users without its own enforcement.

## Migration and failure semantics

Rebuild all backend components against Host v36, and upgrade Android together:
welcome now advertises `mrc-session` v2.
The previous `mrc-json-lines` transport and older application API are rejected.
Authentication, IP/port/phrase, configured native routes and SSH tunnel remain
unchanged. No automatic configuration migration or fallback is performed.

One authenticated network connection carries all goal subscriptions and calls.
Eight pending-auth slots and eight authenticated sessions are available. Native
frames are bounded to 36 MiB, wrapped session frames to 40 MiB. Runtime output may
be silent indefinitely while invisible transport heartbeats continue. Native
one-shot EOF does not close the session. See the precise limits and deadlines in
[PERSISTENT-SESSION.md](docs/PERSISTENT-SESSION.md).

Gateway retains in-flight prompt/consolidation calls across phone disconnection.
Android recovers their original IDs using receipts and Host v36 deduplication;
recovery cannot enqueue a second copy of the same admitted work. Only with
`output_replay: true` do collectors keep capturing while the phone is offline
and resume from its committed output cursor. Default live-only subscriptions
release their attachments on disconnect and resume with new output.
Routine recovery is quiet. Native rejection remains a clear error. Closing Gateway
sends no cancellation request, but output produced while host capture is down
cannot be reconstructed. Preserve Gateway state and Host admission receipts;
disabling output replay deletes neither receipts nor old output journals.

Gateway connection diagnostics are safe stderr JSON captured by the service
journal, **not MRC Error records**. Payloads and phrases are not logged. Downstream
components retain their own native reporting. [systemd deployment](systemd/README.md) describes
the optional independent reverse-SSH service; Gateway knows nothing about SSH.

Run the Gateway tests from the repository root with `cargo test --locked --manifest-path components/gateway/Cargo.toml` and `python3 components/gateway/scripts/test_configure.py`. The session fixtures use local sockets. Android and deployed remote clients require separate interoperability checks.
