# mrc-runtime-gate

Independent Linux Unix-socket service for bounded invocation of registered local
component executables. Gate owns only generic dispatch, channels, child process
settlement and owned callback connectivity, using shared OpenSSH transport. It never reads Queue state,
judges component products, settles claims or replays operations.

```sh
cargo build --locked --manifest-path components/runtime-gate/Cargo.toml
install -d -m 0700 /run/user/1000/mrc
mrc-runtime-gate serve --config /absolute/gate.json
```

See the [local configuration example](#local-configuration-example). Paths and target registration are explicit;
no PATH search or shell command is used for dispatch. The local parent must exist,
be owned by the service user and have no group/other permissions. The listener
is 0600. An advisory lock excludes a second owner. Gate uses Invocation's shared
[stale Unix-socket recovery](../invocation/README.md#owned-unix-listener-recovery)
for both listeners: only a same-user stale socket in the private parent can be
reclaimed after a refused connection and Linux listener-table check. Live or
inconclusive listeners, files, symlinks and foreign-owned paths are preserved.
Shutdown and partial-startup rollback remove only the bound socket's filesystem
identity (device and inode, without following symlinks). A replacement entry is
preserved and reported as a cleanup failure; an already-absent path needs no
cleanup. This applies to both invocation and local control listeners.
`describe --json`, `--help`, `--version` are static and have no store/tunnel effects.

## Optional execution budgets

`timeout_seconds` is an optional caller execution budget. Omission/null means no
duration limit; a supplied duration must be positive and representable, without
an arbitrary one-hour ceiling. `max_timeout_seconds` is an optional explicit
administrator admission policy, absent by default. If selected, an unbounded or
longer request is rejected **before dispatch**, with known non-execution; Gate
never silently shortens a request. The adapter waits for Gate's correlated result
without inventing an additional execution deadline. Cancellation, disconnect,
frame I/O bounds, concurrent admission, and bounded cleanup remain enforced.
Invocation request/reply version is now **3**; the separate provisioning/control
protocol remains **2**. Matching Gate and adapter binaries are required. Existing
explicit service policies are preserved, not silently removed.

## Exchange and bounds

Wire owns `interfaces/runtime_gate.rs` and generated schema assets. One connection
carries one LF-terminated Gate request and one LF-terminated reply followed by EOF.
Keep the request connection open while waiting; client EOF/extra input means
abandonment. Fields are protocol `mrc-runtime-gate`, version 3, correlation `id`,
registered `target`, optional `timeout_seconds`, and a common component `request`. The
nested request selects stdout result delivery; its output targets pass unchanged.

| Boundary | Limit |
| --- | --- |
| Startup config | 1 MiB |
| Gate request / adapter input | 2 MiB including LF |
| Re-encoded nested component request | 1 MiB excluding LF |
| Child stdout | 16 MiB + LF |
| Child stderr | Shared streaming observer; no aggregate evidence cap |
| Reply | 23 MiB including LF |
| Targets / exports | 128 / 16 |
| Concurrent callback/control connections | configured 1–32; excess admission is rejected |
| Per-call execution budget | absent/null: no deadline; otherwise positive representable seconds; explicit service policy rejects incompatible requests |
| Request read / reply write | 5 seconds each |
| Final stream drain after observed direct-child exit | 2 seconds, then owned cleanup |
| Child cleanup | 3 seconds |

The reply carries base64 stdout, process facts, a bounded `observed_reports`
summary and optional transport failure with a report reference. Child stderr is
retained by the shared observer, never copied into the reply. Nonzero component exit is a process fact, not a Gate failure.
Gate does not parse component success/error JSON. `process.started` is true after
spawn, false for confirmed pre-dispatch rejection, and null in an adapter reply
when dispatch is unknown. `settled` confirms leader reap with exit/signal;
`stdout_eof` and `stderr_eof` independently confirm channel closure. A transport
success requires all three. Original stderr remains accessible by observation reference when retained.
Functional partial stdout keeps its declared process/completeness facts.

Unknown target and spawn failure have no target effects. Malformed/truncated
requests close without dispatch or a manufactured correlated response. A lost
exchange after sending may have effects; the adapter returns `gate_exchange_lost`
with uncertainty. Cancellation closes the connection, which asks Gate to stop the
owned process group and await cleanup. It does not confirm cancellation to the
remote caller. Gate signals the group before reaping its leader, preserving PID
identity. Confirmed work is not changed by a later cancellation. Queue claims are
unaffected by process cleanup.

Direct-child exit is observed concurrently with stdin/stdout/stderr handling,
without reaping the leader. It starts a separate two-second final-drain phase;
it does not impose a deadline on active work. An unfinished exchange then reports
`post_exit_drain_uncertain` and enters existing bounded process-group cleanup.
A reaped leader's known exit remains in process facts even if an escaped
descendant prevents channel closure. Neither group cleanup nor leader exit proves
that remote or escaped effects have stopped. Failed exit observation revokes
group signalling rather than relying on an unconfirmed numeric identity.

SIGTERM/SIGINT stops admission, cancels active calls, joins child owners, stops
exports and removes the owned listener. Cleanup failures fail visibly. Forced
termination cannot promise cleanup or remove durable component effects.

The first invocation failure remains the reply's failure code; subsequent cleanup
or observer failures can increase uncertainty but cannot replace that outcome.
The reply's report reference points to the latest report, whose existing `causes`
links retain the preceding reports, including the primary native failure.
Shutdown likewise returns its original service error (or first cleanup error if
there was no earlier failure), while reporting every cleanup failure separately
through Reporting with native facts. All remaining cleanup is still attempted;
export cleanup does not collapse distinct native errors into a generic message.
No retry, alternate archive, or additional error transport is introduced.

## Automatic callback connectivity

A Gate daemon can serve tools from multiple remote Execute hosts. Enable a
**separate local-only control listener** in its deployment configuration:

```json
"control_socket_path": "/run/user/1000/mrc/gate-control.sock"
```

Its parent must already exist, be private and owned by the daemon user. The
listener is 0600 and accepts the same local UID only. Never forward this control
listener: only the callback listener is exposed to remote tools. The two paths
must differ; existing files are conflicts, never silently unlinked.

The runtime profile declares requirements under `execution`, not remote paths:

```json
"gate": {
  "control_socket_path": "/run/user/1000/mrc/gate-control.sock",
  "targets": ["goal", "queue", "artifact"]
}
```

Submit uses the structured `execution.execute_endpoint.ssh` connection (or local
placement if absent) and sends an `ensure` control request. These SSH settings
are interpreted on the Gate host, where the forwarding client runs; its key and
config files must be available there. Submit must be able to reach the local
control listener. This automatic preparation path assumes Submit and Gate share
that local control interface; it does not remotely bootstrap the Gate daemon.
No SSH command parsing, duplicated host list, automatic daemon start, or new
remote socket name is needed in the profile.

Gate checks that all named targets are registered before provisioning. For a
remote location it allocates a private `/tmp/mrc-forward-<uuid>` directory and
socket on that host, plus a private local SSH control path. Shared
`mrc-invocation` forwarding code starts an owned tunnel to the existing callback
listener. An acknowledged live export is reused for an identical connection;
concurrent ensure requests are serialized so they cannot create duplicates.
Local placement returns the existing callback listener without a tunnel.

After a validated, correlated acknowledgement, Submit freezes the resulting
mapping in the existing Execute runtime configuration. Execute then derives the
protected `config.runtime_gate` binding separately for each Gate-backed tool.
Ordinary per-tool configuration remains under Execute's `tool_config` map;
profiles cannot supply or override protected `runtime_gate` bindings. Allocated
paths are never saved back into profiles or added as top-level request fields.
Do not mix `execution.gate` with explicit `execution.runtime.gate_sockets` paths.

Control uses protocol `mrc-gate-control`, version 2; one LF-terminated request and
reply, each bounded to 64 KiB. Requests have `id` and a tagged `command`:
- `{"type":"ensure","connection":null,"targets":["goal"]}` for local access;
  replace null with a structured SSH connection for remote access.
- `{"type":"release","export_id":"<returned-id>"}` for explicit export removal.

Replies have the same `id`, and a tagged `result`: `ready` with `export_id`
(null locally) and `socket_path`, `released`, or `error` with `code` and
`effects_uncertain`. Discovery exposes both control schemas. Target restrictions
are Gate's existing registration policy, not separate per-host authorization:
access to a forwarded callback socket reaches the Gate's registered targets.

Exports belong to Gate, not the preparation connection or an individual Run.
They remain available for subsequent Runs until explicit release or Gate
shutdown; releasing a shared export affects all its users. Up to 16 total static
and dynamic exports are admitted. Control connections share the configured
connection bound. Admitted provisioning finishes despite client disconnect;
shutdown joins those owners before cleanup. Transport operations have the bounded
SSH deadlines described below; queued control work can outlive a client's
60-second acknowledgement deadline. Missing acknowledgements are uncertain and
are never automatically retried. A known-dead dynamic export returns
`export_lost`; it is not silently reconnected or retargeted. Other Gate callbacks
remain available. Release explicitly before creating a replacement.

Normal shutdown stops all owned forwards, cleans their generated remote
socket/directories and removes both local listeners. Required cleanup failures
are errors; SIGKILL or unavailable SSH cannot promise remote cleanup. Explicit
startup `exports` remain available for deployments that commission paths
manually, but are not required for automatic runtime preparation.

## Explicit deployment OpenSSH exports

Append entries like the [SSH export example](#ssh-export-entry-example) to the Gate config's
`exports` array. `ssh_binary`, `destination`, `config_file`, `control_path`, and
`remote_socket` are explicit trusted deployment configuration. Gate starts a
foreground master for each export and owns its lifetime separately from calls.
Control `check` acknowledges the master; exactly one control `forward` requests
`-R remote_socket:local_socket`. A forward acknowledgement establishes listener
setup, not target health. A component exchange establishes reachability separately.

Configure noninteractive authentication in the selected SSH config; keep host-key
checking enabled and provision known hosts. Gate forces BatchMode, strict host-key
checking, no agent forwarding, no background forking and no ControlPersist. Private
control directories must already exist and control paths must be unused. Both
socket paths must exclude `:` for this narrow forwarding form. Remote parent
directories must already exist and be private. The server must permit StreamLocal
forwarding; configure `StreamLocalBindMask 0177` and `StreamLocalBindUnlink no`.
An existing remote listener must fail, not be silently replaced. Server policy
controls unlink behavior; client options cannot override it.

Master acknowledgement has a 15-second budget and forwarding a 10-second budget;
short control processes have bounded owned termination. Shutdown asks the master
to exit, waits, then forces cleanup if necessary and reports unconfirmed remote
listener cleanup. Explicit startup export loss fails the service; it never reconnects or replays.
With up to 16 exports, sequential startup/shutdown can take multiple such budgets.
Provision/restart explicitly after failure; inspect stale remote listeners before
removal. External service-managed tunnels are also supported.

These are trusted per-user endpoints, not a sandbox or per-model authentication.
Access to a forwarded socket grants access to registered targets. Required replies
never flow through Broker. See [Broker](../broker/README.md) for separate output
exports with independently allocated producer addresses, and
[Setup](../setup/README.md) for launching Execute remotely.

Acceptance: `tests/integration/runtime/runtime-gate.py --bin-dir /absolute/build/debug` uses actual
Unix sockets and the current v3 Gate/adapter contract. It checks opaque channels,
correlation, explicit policy, natural waiting, post-exit settlement and no replay.
Retired v1 Queue/Understanding/tool-domain cases are not compatibility requirements
and are no longer part of this Gate-only harness; this is not full domain acceptance.
`tests/ssh/runtime-gate-ssh.py` uses actual OpenSSH and two isolated chroot filesystems
on loopback. See the OpenSSH manuals for transport configuration.
[ssh(1)](https://man.openbsd.org/ssh),
[ssh_config(5)](https://man.openbsd.org/ssh_config),
[sshd_config(5)](https://man.openbsd.org/sshd_config).

Automatic provisioning acceptance (test-owned daemon, no installed service or
profile changes):

```sh
python3 tests/ssh/gate-routes.py --gate components/runtime-gate/target/debug/mrc-runtime-gate \
  --submit components/submit/target/debug/mrc-submit
# Add --ssh-config /absolute/config --destination server1 for real SSH.
```

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

### Read-only responsiveness

The correlated control `ping`/`pong` exchange is accepted on both the optional
control listener and the invocation listener. The invocation listener accepts no
mutable control operations (Ensure/Release); those remain control-listener-only.
A ping never invokes a target or provisions an export. It proves protocol
responsiveness only, not downstream availability. The shared client bounds each
check to five seconds including connection and reply.

## Local configuration example

```json
{
  "socket_path": "/run/user/1000/mrc/gate.sock",
  "targets": {
    "runtime": {
      "command": "/usr/local/bin/mrc-runtime-client",
      "args": [
        "invoke"
      ],
      "cwd": null
    },
    "understanding": {
      "command": "/usr/local/bin/mrc-understanding",
      "args": [
        "invoke"
      ],
      "cwd": null
    }
  },
  "max_connections": 8,
  "exports": [],
  "control_socket_path": "/run/user/1000/mrc/gate-control.sock"
}
```

## SSH export entry example

```json
{
  "ssh_binary": "/usr/bin/ssh",
  "destination": "execute-host",
  "config_file": "/home/me/.ssh/mrc.conf",
  "control_path": "/run/user/1000/mrc/gate-export.ctl",
  "remote_socket": "/run/user/1000/mrc/gate.sock"
}
```
