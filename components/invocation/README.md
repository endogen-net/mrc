# Shared component launch transport

`mrc-invocation` is a library linked into callers, not a daemon or a component
framework. Wire owns the endpoint/SSH connection shapes. This library interprets
them to construct a local or OpenSSH-backed process command. Callees implement
only their normal component protocol; no callee-specific SSH support is needed.

The common launch function accepts the target executable, argument words,
optional SSH connection and target cwd. It returns a standard command usable by
synchronous or Tokio exchange adapters. It does not spawn a shell locally.
OpenSSH executes one fixed remote shell command; all target words are quoted.
Request data is exclusively stdin, never concatenated into that command.

Caller adapters retain protocol-specific frame/byte limits, correlation/product
validation, backpressure and owned-process shutdown. Their behavior is the same
for local and SSH endpoints; no transport-specific domain branches or retries.
This library deliberately does not merge domain-specific exchange loops into a
new component runtime. Cancellation of SSH is not proof of remote cancellation.

Omitting `ssh` selects local launch. Otherwise the connection contains absolute
`ssh_binary` and `config_file` paths on the calling host and a destination alias
(or user@host). The target executable and cwd are absolute paths on the remote
host. SSH runs noninteractively with strict host-key checking, no PTY, no stdin
redirection, no backgrounding, no forwarding and no connection multiplexing.
An operator-provisioned OpenSSH configuration supplies authentication, host
aliases and connection policy. No tunnel or service is required for invocation.
Broker diagnostic exports and Gate callbacks are separate public mechanisms.

Users include Run's Execute/Turn/Auth/State/Artifact adapters, Context source
calls, Submit preparation and exec handoff, Consolidate, Setup endpoint discovery
and tests, CLI component queries, Host process launch, Gate target launch and Flow.
Artifact retention options carry the same optional SSH connection independently
of Execute. Outbound capabilities are explicit, not ambient component dependencies.

The optional `exchange` feature contains the one-shot process exchange previously
local to Run: bounded/zeroized private stdout, report observation, cancellation,
post-exit draining and bounded child cleanup. Run reexports it; the Auth-owned
client library uses the same implementation for both Run and Turn. Protocol bounds,
correlation, domain outcomes and public messages remain with their component
callers. This extraction avoids a second subprocess/diagnostic stack for credential
renewal and does not add transport retries or a component runtime.

## Independent client addresses and discovery

Wire's `Endpoint` may contain an optional `client` executable address. It has the
same `command`, `args`, optional `ssh` and optional `discovery` address fields, but
cannot contain another `client` address. Existing top-level fields remain the
execution address interpreted by the preceding runtime component. For example:

```json
{
  "command": "/usr/local/bin/mrc-state",
  "args": ["invoke"],
  "client": {
    "command": "/usr/local/bin/mrc-state",
    "args": ["invoke"],
    "ssh": {
      "ssh_binary": "/usr/bin/ssh",
      "config_file": "/home/user/.ssh/config",
      "destination": "state-host"
    }
  }
}
```

Here the execution address is local to State's runtime host; the client address
is interpreted on the independent caller's host. `client_endpoint()` selects the
client address when present, otherwise the execution address. This is selection,
not failover: a failed client operation is not retried at the execution address.
It does not infer SSH routes, scan binaries or create socket tunnels. Configuration
and resource references still travel in the ordinary owner request; an address
does not select another database or translate configuration paths automatically.

`describe_command()` constructs discovery using that selection and its own
discovery arguments (default `describe --json`). It does not spawn, allocate State,
prepare a prompt or require Host/Submit. Exchange adapters retain their existing
bounds, native error evidence, role/correlation checks and result handling. CLI
direct component invocations and Setup discovery now use this address selection;
runtime producers continue using execution addresses. Existing configurations
without `client` keep their behavior; configurations using it require updated
consumers of that endpoint schema. Explicit `null`, empty and nested client
addresses are invalid, rather than alternative spellings of omission.

Command exposure is projected from the owner's normal request schema through
Wire's `Contract::commands()`, not maintained as a second command registry. See
[Wire](../wire/README.md). No generic interactive command dispatcher or independent
mailbox service is implied by this foundation.

Focused verification (source-built State; no model or MRC services):

```sh
cargo test --manifest-path components/wire/Cargo.toml --test component_commands
cargo test --manifest-path components/invocation/Cargo.toml --test client_commands
MRC_TEST_STATE_BIN=/absolute/mrc-state cargo test --manifest-path components/invocation/Cargo.toml \
  --test client_commands real_state -- --ignored
python3 components/invocation/tests/client_commands_ssh_check.py --state-bin /absolute/mrc-state
python3 components/invocation/tests/client_commands_ssh_check.py --state-bin /absolute/mrc-state --cli-commands --goal-bin /absolute/mrc-goal
```

The last command starts and stops a private loopback SSH server with synthetic keys
and retains logs/verdict. It is not a cross-host topology test or a service install.

## General transport verification

```sh
cd components/invocation
cargo test --locked --offline
MRC_TEST_SSH_CONFIG=/absolute/config MRC_TEST_SSH_HOST=server1 \
  MRC_TEST_REMOTE_COMPONENT=/opt/mrc/bin/mrc-execute \
  cargo test --locked --offline real_ssh -- --ignored
```

The opt-in SSH test contacts only the declared host, exchanges harmless bytes
and checks fixed exit/cwd/diagnostic behavior, optionally reading component
static discovery. It does not install binaries, start services or call providers.

## Prepared retention selection

Wire's `interfaces::invocation` owns `Retention`, `RetentionHandoff` and
`RetentionReady`. Host's invocation option `retention` normally selects
`environment`; Submit composers explicitly select `prepared`. This is an
executable capability contract, not component-name detection. Other executables
must not be opted in unless they implement it.

The caller appends `--retention-handoff=local|remote`, sends the normal LF
request and keeps stdin open. After verifying its selection, the producer emits
one LF JSON `mrc-retention` v2 record on stdout with the request trace, a
required `socket` (absolute caller-host path or explicit null), and required
`replacement` (null for acknowledgement-only work, otherwise
`{"component":"mrc-run","ssh":false}` or the selected owner's equivalent).
This declares a **possible** exec replacement, not proof it has started:
preparation can still fail with the original owner's terminal report. The record limit
is 4096 bytes including LF. The caller validates framing, version, correlation,
path and a bounded Error readiness ping, freezes the selection on its existing
observer, then sends `RetentionReady` (protocol/version 2/trace) on stdin and closes
it. The producer waits at most five seconds for the correlated acknowledgement;
invalid acknowledgement, EOF or timeout fails without replay. Preparation itself
has no added watchdog. Hosted functional products use existing Output targets.

`Observation::await_selection` holds stderr in its existing transient evidence
store without selecting an archive. `select_retention` freezes the selection
once and streams any prefix through the existing writer without reparsing it.
Explicit disablement discards ordinary transient evidence. Missing selection is
not disablement: existing entry escalation/journaling preserves original bytes.
Archive failure and lost acknowledgements retain native uncertainty without retry.

Remote address mapping and connection lifetime are operator-owned. Submit's
runtime maps its preparation-host `error_socket` to `caller_error_socket` for the
same service; no tunnel or remote archive helper is provisioned. Ordinary SSH
upstream stderr framing and observation remain unchanged.

Persisted invocation packages retain their stored selection; no migration or
rewrite is performed. Older packages without `retention` retain environment
observation. They must be explicitly replaced with prepared packages before
relying on runtime-selected caller retention. Prepared packages now require an
explicit `reporting_component`; old prepared packages without it fail validation
and must be explicitly replaced, not silently rewritten. Deploy coordinated
Host v32, handoff-v2 Submit and submitting clients; updating only one side is insufficient.

### Supervised terminal settlement

Host composers explicitly supply `Invocation.reporting_component`; omission is a
plain process contract, not permission to infer the owner from an executable.
Prepared invocations require it. `Observation::scope_terminals` restricts the
terminal control summary to that owner and its declared possible replacement,
matching trace and optional request ID exactly (including absence). Other valid
reports remain original evidence, but cannot overwrite that terminal or make the
outer execution uncertain merely by declaring their own uncertainty.

After stderr is drained, `supervised_terminal` applies common reporting/outcome/
exit validation before Host archives process settlement. The owner's explicit
`settlement: "uncertain"`, malformed/incomplete control reporting or an unreported
nonzero exit remains uncertain. No terminal is required for ordinary exit 0.
A linked delivery-failure terminal cannot erase an earlier owner's uncertainty.
Retention success is independent and cannot clear execution uncertainty; signal,
forced cancellation, stderr-read failure and possible SSH exit 255 remain uncertain.
This changes no product validation and inspects neither model prose nor nested outcomes.

## Owned Unix-listener recovery

`unix_socket::bind` centralizes startup recovery for Host, Mailbox, Error and
Runtime Gate listeners. An exclusive advisory lock on the parent directory
serializes participating bind/reclaim operations. Reclamation requires a
same-user socket in a same-user, non-group/other-accessible parent, a refused
connection, no matching entry in Linux `/proc/net/unix`, and an unchanged
device/inode before unlink. Missing paths proceed to bind. Live listeners,
non-sockets, symlinks, foreign ownership, unavailable listener evidence and
replacement paths are preserved as conflicts. On non-Linux systems an existing
socket is not automatically reclaimed.

This avoids manual stale-socket deletion after a crash without treating a failed
probe alone as proof that a listener is dead. Existing owner locks and
identity-checked shutdown cleanup remain in their components; no service scan,
daemon restart or fallback endpoint is introduced.

## Owned reverse Unix-socket forwards

The optional `forward` feature exposes the shared SSH forwarding mechanism used
by Broker and Runtime Gate. The services—not this library—own returned forwards,
choose policy, authorize provisioning, reuse exports, and explicitly stop them.
`allocated` creates fresh private namespaces and returns an acknowledged export;
`Forward::start` supports explicitly commissioned paths. No reconnect or replay
is performed. Remote namespace cleanup failures remain errors. This module is
transport-only: it does not broadcast output or dispatch Gate callbacks. Explicit
SSH forwarding setup logs structural attempt/failure/cleanup facts through the
ordinary Reporting path; it does not log keys or add automatic reconnect.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
