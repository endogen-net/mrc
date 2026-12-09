# mrc-crond / mrc-cron

Interval/manual scheduling for Queue-targeted model submissions. Cron owns entries,
timers and duplicate-skipping policy. It enqueues through public Host control;
Host → Submit → Run still owns execution. No model engine or Queue consumer is
embedded here.

## Behavior

- Each entry has a daemon-assigned UUID, explicit `queue_id`, ordinary unresolved
  `submission` inputs, `schedule`, `enabled`, and `skip_if_queued`. The submission
  selects an explicit runtime profile and optional scope metadata. Creation and
  triggering do not open or require a Host Session.
- `{"type":"interval","seconds":3600}` waits an hour between attempts.
  `{"type":"manual"}` has no automatic timer. Intervals are integer seconds,
  from 1 to 315360000. There are no wall-clock expressions or time zones.
- Startup, adding and updating an enabled interval entry begin a **full fresh
  wait**. Timers use a monotonic clock and are not stored. Downtime or delayed
  processing never causes catch-up/replay or a burst of elapsed ticks.
- `start` enqueues one occurrence now, even for a disabled/manual entry. It does
  not reset the regular interval. Updating replaces the entire spec and resets
  its interval; the ID and original model attribution remain unchanged; Queue targeting follows the new spec.
- Every occurrence is enqueued, never directly executed. **Cron does not start
  Queue, change autostart, or recover interrupted work.** Existing Queue controls
  remain separate. In particular, enabling Queue autostart while idle does not
  start it, and Host restart leaves draining stopped.
- With `skip_if_queued:true`, cron queries Queue for its entry UUID. Pending,
  in-flight/stopping and retained interrupted work block another addition;
  deleted/completed work does not. Lookup covers all rows, not the preview page.
  Equal prompts from different entries are distinct. A skipped tick is discarded.
- The daemon serializes automatic and manual triggers. Queue only stores an
  optional `origin_id` outside the prompt and answers an origin query. There is
  no Queue uniqueness constraint, check-and-add transaction or scheduling policy.
- An unsuccessful exchange is reported. An uncertain enqueue is **not retried**;
  subsequent independent interval occurrences remain possible. No durable
  occurrence ledger or execution recovery exists in cron.
- Selecting sustainable intervals and managing Queue growth belongs to the user
  or controlling model. Cron does not police model behavior or backlog. Its
  physical entry store has a 1024-entry/64-MiB spec bound; Queue retains its own
  existing storage bounds.

## Run and manage

Build with `cargo build --locked --manifest-path components/cron/Cargo.toml`; normal suite
build/install also includes both binaries. Installation only copies binaries—it
never starts/restarts services. Use coordinated Host clients: this adds **Host
protocol v21**. Cron protocol and private store are format v2; earlier formats
are rejected without migration. Omitted origin IDs mean unmarked Queue work.

Configure the daemon for the intended installation using its current owner
configuration contract (`mrc-crond describe --json` and `mrc-cron describe --json`). Its runtime block is
ordinary runtime-client configuration, not a resolved runtime or live resources.
The daemon's configured model ID is captured when an entry is created and stored
with it. Model arguments cannot select user attribution, executables, databases,
Host sockets or runtime routes. Submit resolves explicit runtime/profile settings when Queue
actually executes each package.

All paths are explicit. Parent directories must already exist. The daemon owns a
private SQLite database and exclusive lifetime locks, and binds a private Unix
control socket. These are cron ownership locks, not locks on Sessions or their paths.
Only the daemon writes entries; clients never open its database. Current-format
mismatches/corruption fail visibly; there is no automatic migration or repair.

```sh
mrc-crond --config /absolute/path/cron.json
mrc-cron --socket /absolute/path/cron.sock add --spec /absolute/path/entry.json
mrc-cron --socket /absolute/path/cron.sock list --queue-id QUEUE-ID
mrc-cron --socket /absolute/path/cron.sock read ENTRY-UUID
mrc-cron --socket /absolute/path/cron.sock update ENTRY-UUID --spec /absolute/path/entry.json
mrc-cron --socket /absolute/path/cron.sock start ENTRY-UUID
mrc-cron --socket /absolute/path/cron.sock delete ENTRY-UUID
```

Read, delete and start identify entries by UUID alone. List accepts optional
`--queue-id`; omitting it lists entries across Queues. Origin checks always use
the entry's Queue plus its UUID, not its prompt or execution Session.

Output is structural JSON. List pages contain at most 16 entries; pass
`--after-id UUID` when `next_after` is non-null. Set `enabled:false` through an
update to disable automatic triggers. Deleting a cron entry does not delete its
already-queued work.

On SIGINT/SIGTERM the daemon finishes its bounded current control/Host exchange,
then removes its listener and closes storage. It does not cancel Host work.
SIGKILL can leave a socket pathname; restart removes a disconnected socket under
its ownership lock. It never resumes an old occurrence. Startup failures use the
shared entry-owned Emergency journal. Ordinary operation errors use Reporting;
select Error retention through the usual external service observation/selection.
Optional `output_targets` in daemon config receive structured `cron_trigger`
diagnostics (entry ID, disposition, admitted Queue trace), not prompt contents.
Diagnostics are not durable Error or State history.

## Model / Gate integration

The same `mrc-cron` executable is a model tool adapter and the direct Gate target;
there is no copied scheduler or second client implementation. `describe --json`
and `invoke` / `describe_tools` are side-effect free. One model tool,
`cron_manage`, accepts a typed command, for example:

```json
{"operation":"start","input":{"id":"ENTRY-UUID"}}
```

Configure a Gate target named `cron`:

```json
{"command":"/usr/local/bin/mrc-cron","args":["invoke"],"cwd":null}
```

Expose `/usr/local/bin/mrc-cron` in an explicitly selected tool profile, with
trusted tool configuration:

```json
{"cron":{"socket_path":"/run/user/1000/mrc/cron.sock","timeout_seconds":130}}
```

The runtime's `gate_sockets.cron` route selects Gate; Execute supplies protected
`runtime_gate`. Model calls use Execute's `mrc-runtime-invoke` helper → Gate →
`mrc-cron` → daemon. Only the direct Gate target receives the stripped client
configuration. There is no alternate direct-socket fallback after Gate failure.
Allow at least 140 seconds on Gate for the default client timeout (or explicitly
configure smaller compatible exchange limits). Local socket ownership and trusted
profile configuration are the authority boundary, as with existing runtime tools;
there is no additional cron-specific per-Queue ACL.

## Failure evidence

Failure observations retain the admitted operation/request and selected schedule
and Queue identities when known, without copying submission prompts. Background
trigger failures identify their schedule, Queue and attempt trace. Host exchanges
retain their own request identity and native evidence; a Host rejection's report
is linked explicitly through the Cron boundary reports, not embedded only in text.
These records use ordinary Reporting/Invocation retention into the selected Error
archive. A generated report ID is not an acknowledgement of durable storage.

## Verification

```sh
cargo test --locked --manifest-path components/cron/Cargo.toml
cargo test --locked --manifest-path components/host/Cargo.toml --lib queue -- --test-threads=1
```

For private executable acceptance, build cron, Host, Gate and Execute to one
absolute `CARGO_TARGET_DIR`, then:

```sh
python3 tests/components/cron/acceptance.py --bins "$CARGO_TARGET_DIR/debug"
```

The fixture uses private sockets/databases/XDG state and checks Gate-routed CRUD,
manual enqueue, dedup/deletion, model attribution, fresh crash/restart waits,
Queue-control separation and lost-ack no-retry. It does not use a live provider.

For focused public archive retrieval checks, build Cron, the Broker tools, Error
and Invocation's `mrc-observe` into one target directory, then run:

```sh
python3 -B tests/components/error/cron_broker_boundaries.py "$CARGO_TARGET_DIR/debug"
```

This uses private services and controlled Host/Broker peers, and retrieves evidence
through Error's public interface rather than reconstructing it from client output.
