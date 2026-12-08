# mrcd

## Supervised settlement (Host v32)

Composers declare `Invocation.reporting_component` for a common terminal-report
contract, independently of executable spelling. It is required with `retention:
"prepared"`. Submit's correlated handoff v2 adds its possible exec owner's
component and SSH flag; preparation can still fail under the original owner.
Host validates only those owners' exact outer trace/request terminal settlement,
not nested error outcomes or model prose. Known failure releases ordering like
success. Explicit unknown effects, invalid/missing nonzero terminal reporting,
signals, forced termination and transport loss remain diagnostic uncertainty.
Live process ownership, not that uncertainty, controls ordering: after the unit
owner and all its children have completed supervision, the lane is released.
Successful Error retention never clears uncertainty, which is included in
archived process facts before Host settles the activity.

For a requested cooperative cancellation of a direct Run unit, Host separately
tracks whether that unit's session work has stopped. Run may emit the terminal
report fact `cancel_work_stopped: true` after observing its correlated Turn
cancellation, normal endpoint exit, complete streams and successful final
recording settlement. Host accepts it only from the selected Run owner after
successful local supervision, Error retention settlement and mailbox retirement.
The fact remains useful diagnostic evidence without clearing the activity's
external-effects uncertainty: stopping session work is not rollback or proof
that a remote provider did no work. Lane release does not require that fact;
it requires the supervised owner and any children to have settled locally.
Queue item recovery remains Queue-owned. No cancelled interaction is replayed.

Matching Host v32 clients and handoff-v2 Submit are required. Existing prepared
packages without an explicit reporting owner fail validation; there is no
inferred owner, migration or automatic replay. Plain arbitrary processes may
omit the owner and retain the process-only contract. See
[Invocation's contract](../invocation/README.md#supervised-terminal-settlement).
Version labels in older feature/deployment sections below record their original
introduction; Wire and `describe --json` are authoritative for current protocols.

## Per-Session unit scheduling

`OpenSession {}` allocates a Host-owned ordinary UUID and persists its open lifecycle.
`CloseSession { session_id }` closes only an idle session with no waiting units,
owned executions or interruption. Successful close durably releases the session's
admission record; the ID cannot be reopened. New IDs remain Host-issued UUIDs,
not caller-selected names. Unknown/closed sessions are rejected; supplying a UI
identity never creates a lane.
An explicit open Session ID selects FIFO unit ordering, without a startup flag. Every ordinary Session-backed submission is a unit. No-Session submissions remain
immediate, subject to the existing capacity bound, without a pseudo-Session lane.
Host treats session IDs as its own opaque ordering identities, independent of UI
organizers and State history. State remains the final guard against callers outside this Host.

`src/scheduling.rs` owns ordering and ownership, `src/scheduling/storage.rs` owns
bounded persistence, and `src/service/units.rs` composes admission, dispatch and
settlement. An ordinary unit owns one interaction. A composed unit has an owner
process and at most one sequential child; children cannot queue behind their own
parent. Flow starts its worker with `SubmitUnit` and submits children through the
trusted runtime-client `invoke_queued_owned` entry point. Ordinary model submits
never inherit ownership. Queue drains retain one turn across their children;
Queue stop can withdraw its own undispatched drain without generic unit controls.
Host knows neither Flow phases/verdicts nor Queue task contents in its scheduler.

Acceptance does not mean execution has started. Activity facts distinguish
`waiting`, `running`, `interrupted` and `exited`. Waiting invocation packages stay
unresolved; current Output registrations are composed at dispatch and then
frozen for that execution. Submit prepares context/resources only when launched.
`--max-active` bounds active units plus standalone executions, not a coordinator
and its sequential child separately, so a composed unit works at capacity one.
Controls and steering are not unit submissions. CLI attachment selects the open
Run mailbox rather than a coordinator when both are present; between children
there is no open Run mailbox. Confirmed failure releases ownership just like
success. A locally live owner or child blocks the lane; historical outcome
uncertainty does not. This permits fresh work without claiming rollback or
replaying an interrupted invocation.

The service stores a private version-2 atomic snapshot beside its socket, using
`socket.with_extension("units.json")`. The existing Host owner lock protects it.
The snapshot is bounded to 64 MiB, 1024 open sessions and 1024 units; it contains
unresolved invocation packages and ordering facts, not copied Queue tasks or
transcripts. Already-closed, idle entries in a valid version-2 snapshot are
released on load. Entries with unresolved units, lanes or interruptions must
belong to open sessions; invalid state is rejected, not reclaimed. Keep the
socket directory on persistent storage for restart guarantees across reboots.
Corrupt/unavailable storage fails explicitly; it is not reset or migrated.

After restart Host preserves open session identities and duplicate-admission
receipts, but clears old live lanes, invocation packages and interruption gates.
Old active and waiting invocations are not dispatched or replayed. A matching
retired invocation ID is rejected as `invocation_retired`; changed admission
content remains a conflict. Receipt compaction uses private
`<stem>.<invocation>.admitted.json` files beside the snapshot. No history or
diagnostic uncertainty is converted to success.

`UnitStatus` / `host_units` and `SessionExecution` describe current ownership.
When a current lane has no Running/Cancelling owner or child, Host reaps that
ownerless lane and archives a correlated `stale_unit_reaped` warning before
admitting new work or returning the execution view. `ResolveInterruption` /
`host_resolve_interruption` remains a compatibility operation for an exact
retained interruption; it still refuses known live executions, but is no longer
the normal restart prerequisite. Flow's recovery and Queue's item recording
remain separate type-specific operations.

On Linux, direct Host-owned invocation and Mailbox children request SIGKILL if
their parent dies, including a parent-change race check before exec. This is
local child ownership, not proof that arbitrary descendants or remote effects
have ended. Fresh work must not be interpreted as permission to replay old work.

Private acceptance uses real Gate/Host/Broker and deterministic Submit/Run
fixtures. Deployment, service restarts and a live provider run remain separate.

Request composition, process supervision and typed activity-control transport. Host never
captures, replays or relays component output. See the [communication design](../../docs/communication.md).

```sh
mkdir -p "$HOME/.local/state/mrc/host"
chmod 700 "$HOME/.local/state/mrc/host"
mrcd --socket "$HOME/.local/state/mrc/host/control.sock"
```

The socket path must be absolute, with an existing private parent directory.
An advisory lock prevents a second daemon from owning that control endpoint.
Socket permissions are 0600. Host uses Invocation's shared
[stale Unix-socket recovery](../invocation/README.md#owned-unix-listener-recovery).
A same-user stale socket in the private parent can be reclaimed after local
listener evidence is checked under the bind lock. Live listeners, regular
files, symlinks, foreign ownership and inconclusive checks remain conflicts.
Shutdown and failed-startup cleanup remove only the originally bound socket's
filesystem identity (device and inode, without following symlinks). A replacement
entry is preserved and reported as a cleanup failure; an absent path needs no
cleanup. `--max-active` defaults to 4, range 1–64.

To enable the managed Queue, supply an absolute path with `--queue-database PATH`. Create the private parent directory first. Host runs `mrc-queue invoke` against that path, using PATH or `MRC_QUEUE_BIN`, and holds the scheduler lease while running. Omit the flag for a Host without Queue. `mrcd describe --json` publishes the current Host version and shapes. This service is
intentionally long-lived; it is not a component `invoke` loop.

Each control connection takes one LF-terminated `mrc-host` request using the advertised version with
a fresh UUID request_id and an activity UUID trace_id. Replies echo both;
RPC errors include report_id references. Commands:

| Command | Meaning |
| --- | --- |
| open_session / close_session | Allocate a persistent session / close only an idle open session |
| queue_create | Allocate an explicit persistent Queue collection, returning queue_id |
| acquire_presence | Establish one owner presence; reply supplies presence_id; keep this connection open |
| release_presence | Immediately withdraw that owner's whole set; idempotent |
| register | Advertise complete registration under presence_id; reply supplies its generation reference |
| unregister | Remove only the exact acknowledged reference; stale generations cannot remove replacements |
| registrations | Inspect currently eligible complete target+scope declarations |
| submit | Check required registrations, freeze matching targets and admit a supervised process |
| inspect / list / status | Process status and bounded activity listing |
| control / controls / list_controls | Existing client adapters to the independent Mailbox service; Run owns payload semantics |
| cancel | Request orderly cancellation of one activity |

## Receiver-owner lifetime

One held-open Unix connection owns presence for many socket-keyed registrations.
EOF, connection errors, explicit release or unexpected data on that connection
withdraw the owned set, with no retention grace. No heartbeat, TTL or expiry timer
is used. A frozen process retaining its connection remains present; presence is
connection ownership, not application responsiveness.
Host never probes output sockets. A vanished owner is detected by connection closure,
not by claiming a socket pathname proves health.

Register is idempotent for an identical declaration under the same presence.
Changing selection/scope creates a new registration generation. A different live
owner cannot displace a path; the old owner must release it or disconnect first.
References contain socket_path, presence_id and registration_id. These are lifetime
fences, not an authentication mechanism; control access relies on the private socket.

Live presence and registrations are RAM-only. Host restart restores neither.
There is no `--registrations` argument or persistent live registry. Returning owners
acquire fresh presence and re-advertise their complete desired declarations.
Broker retains durable endpoint intent independently; detached CLIs do not own
its presence. Self-managed receivers own their connection and graceful cleanup.
A lost acquisition reply closes the connection and withdraws that owner.

## Admission

Submit fields are invocation (`endpoint`, nullable `cwd`, `payload`), optional
session_id, mailbox (false by default), and required_registrations (empty by default).
Host preserves component input/config without interpreting them.

Each required reference must match a current generation and scope under live owner
presence. Validation, target selection and admission occur under one lock. Missing,
disconnected, replaced or out-of-scope references yield `registration_missing` with
`uncertain:false` before work starts. Passive observers need not be requirements:
monitor loss never blocks unrelated work. CLI restores its desired registrations
through Broker after a definite refusal and retries once with the same trace.
It never retries an ambiguous submission transport outcome.

Admission replies immediately with the caller-known activity ID. Missing binaries
are subsequently visible in Inspect's core exit status. Host writes the request
within five seconds, closes stdin, and owns the child process group until exit.
Root stdout goes to `/dev/null` as configured. Host continuously observes root
stderr through Invocation; a root observer or external supervisor captures Host
itself. Private component stdout exchanges remain independent.

Client disconnection never cancels admitted work. Disconnect/release affects future
admissions only; running producers retain their frozen targets, with bounded
best-effort delivery and no replay. Shutdown terminates owned work; forced group
termination after its grace period is uncertain. Activity supervision and mailboxes
are not restored after Host restart. No automatic resubmission is provided.

## Deployment boundary

Host control is v9; Broker control is v7. Storage format versions are independent.
Rebuild/install Host, Broker, CLI and Run together (and Setup if used). Stop services and let
runs settle before switching binaries. Remove `--registrations PATH` from mrcd
launch/service definitions. Archive the old Host registrations file; do not import
it or grant its entries presence. New Host starts with no live advertisements.
Keep Broker's v2 endpoint definitions unchanged; it re-advertises them on startup.
Session/State data are unaffected. Compilation does not modify personal services or files.

### Generic activity mailbox delivery

`mailbox_submit` relays `{invocation_id, submission_id, command}` to an exact
activity binding. Host validates transport bounds, not operation names or command
meaning. Existing aliases construct Run-owned `{type: steering, text}` or
`{type: set_reasoning_effort, effort}` payloads. Mailbox owns ordered bounded
delivery and idempotent IDs. `mailbox_inspect` returns component identity,
opaque pending commands and `acknowledged` IDs through Mailbox's public interface;
`list_mailboxes` lists the session's open bindings. Consumers use Mailbox directly. An
acknowledgement records consumption, **not application to a model invocation**.
Run owns application policy; Host neither interprets model settings nor carries
engine diagnostics. Actual application facts use selected output targets.

This replaces the v5 text-only steering operations, without legacy aliases. Deploy
matching mrcd, Run, CLI and other Host-protocol clients together; do not restart
mrcd underneath admitted work to perform the transition.

### Admission target inspection (Host v9)

`inspect` returns `activity` and `output_targets`. The latter is the exact validated
target snapshot composed into that activity's request at admission, including IDs,
producer-ingress paths and selections. Registration replacement, owner disconnect,
and later admission do not alter it. It remains available after exit for as long as
Host retains the activity; it is not durable history or proof of socket delivery.
List replies remain compact and do not include targets. Rebuild matching Host
clients for this response contract; older replies must not be interpreted as an
empty target set.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

## Queue commands

- `/queue list`: two columns, stable item number/state and truncated prompt.
- `/queue add TEXT` or `/q add TEXT`: enqueue an ordinary unresolved client submission.
  Adding never launches work or changes autostart, even during an active run.
- `/queue edit NUMBER TEXT`: replace a pending item's task text, preserving its selections and number.
- `/queue delete NUMBER`: soft-delete a pending item. An interrupted item first runs the
  existing State completion-unknown acknowledgement; clear it only on confirmed success.
  Refuse deletion of an actively executing item.
- `/queue restore NUMBER`: restore a deleted item to its original position; do not start it.
  Previously executed work retains its recovery reference and notice.
- `/queue start`: launch the retained interrupted item with recovery context, or the next
  pending submission, subject to Session activity settlement and Host capacity. Does not change
  autostart. Never launch a second copy while the prior activity is running or stopping.
- `/queue auto on|off`: control continuation after an active queued item settles.
  `on` while idle does not launch anything; `off` lets current execution finish.
  A new Host starts with autostart off.
- `/queue stop`: autostart off; send ordinary steering requesting a handoff and graceful
  finish. Never cancel tools, kill processes, impose a stop timer, or force a final response.
  Already-dispatched tools settle normally. Stopping may take time and handoff is not guaranteed.
Starting interrupted work submits a new ordinary interaction with the original task, interruption context and previous State trace reference. Consult the
previous interaction for its handoff; Queue does not duplicate transcripts. There is no
separate resume command.

Bare `/queue` lists the selected collection. Unknown operations and malformed arguments show usage.
There are no hard/soft stop, kill, pause, undo, or abandon CLI commands.

Numbers increase per Session while a queue exists, including deleted and in-flight items.
Never renumber after drain/delete. When no pending/in-flight work remains, delete tombstones
and reset numbering: the next addition is 1. Deleting the final item therefore ends the
queue and cannot subsequently be restored. Draining is sequential and Host-owned;
Submit and Run remain single-request components. Restart never resumes automatically.

### Stop diagnostics

Host emits structured `queue.stop` lifecycle facts through existing Broker Output routes:
request recorded, steering accepted, steering acknowledged after Run persistence, and
process settlement confirmed or unconfirmed. CLI supplies readable wording without requiring
raw diagnostics mode. Tool execution progress remains its owner's ordinary progress output.
Accepted/acknowledged is not stopped; confirmed settlement is not proof of remote descendants'
termination or of a successfully produced handoff. Output is live/best-effort, not durable Error
storage; `/queue list` remains an on-demand view of the retained state.

Host protocol v19 and submission-store format v4 require coordinated binaries.
Older submission stores are rejected without mutation or automatic migration.

### Queue producer origin metadata

A queued submission may carry `origin_id`, a producer-assigned UUID outside its
prompt/envelope. `queue_contains_origin` takes `session_id` and `origin_id`, and
returns `queue_origin` with the same scope and `present`. It examines all
outstanding rows, including retained in-flight/interrupted work, excluding
deleted rows. Unmarked submissions remain valid. Queue applies no producer
policy or uniqueness guard; cron serializes its own check/skip/add sequence.

### Queue list pages

`QueueStatus` accepts `after_number` (default 0, exclusive) and `limit`
(default 16, 1–100). Items are ordered by their stable per-Session number, including
reserved and deleted items. `more` means there are later items; continue using the
last returned `position` as `after_number`. Pending counts and unresolved references
remain queue-wide, not page-local. Reads do not start or extract work.

Pages observe current state, not a frozen snapshot. Removal of earlier items does
not shift the cursor. Numbers reset when the queue is emptied: start a new listing
from 0 then. Prompt fields are explicitly bounded previews; use `QueueRead` to
retrieve the complete original package in byte chunks and concatenate before parsing.
The CLI displays the first page. Use the owner operation with an explicit cursor for later pages.

`QueueCheckReservations` exposes Queue's read-only exact ordered pending-reservation
check to Flow recovery. An accepted receipt confirms the check, not execution
admission; conflicts never repair reservations or change draining.

### Submit retention selection (protocol v19)

Submit composers request `Invocation.retention = prepared`. Host uses its
existing shared Invocation observer with deferred selection and the public
[prepared-retention handoff](../invocation/README.md#prepared-retention-selection).
It never interprets Submit's configuration or resolves runtime profiles. Other
executables retain the normal environment-observation mode. Coordinated Host,
Submit and submitting clients are required; no services are upgraded or restarted
automatically, and persisted packages are not silently rewritten.

### Session execution view (protocol v19)

`goal_execution {session_id}` is a read-only coherent snapshot of the owning unit, its live interactions, and its current mailbox control target. Unit coordinators are not interactions. An active unit with no interaction is the normal between-child interval. Closing a mailbox removes the control target but keeps the finishing interaction visible. `inspect` additionally returns immutable `execution` facts: owning unit, coordinator role, and Host-process-local dispatch order (zero for undispatched retained work). These are Host ownership facts, not Flow phases or success judgments. Clients must not infer Run ownership from component names, the legacy `queued` flag, or Output text.

### Prepared Queue operations (v20)

Host does not interpret Submit input or write recovery prompts. Clients invoke
Submit's `queue` preparation operation for edit, stop and interrupted-work actions.
`queue_start` only drains already-prepared pending work and rejects unresolved
handoffs. `queue_resume` supplies a fresh package; `queue_abandon` supplies an
acknowledgement invocation and a separately identified restorable package. The
original handoff remains until the acknowledgement process settles successfully.
`queue_replace` compares the item identity and original text under Queue's write
transaction. `queue_stop` receives the caller's typed mailbox control.

Queue packages carry explicit original `text` outside their opaque invocation.
The Host request bound is 40 MiB so the two bounded packages in an abandonment
request fit; each invocation payload remains limited to 16 MiB.

## Independent Queue collections

Host v29 carries collection operations through `QueueData { command }`, with a
Queue-owned `CollectionCommand` and `CollectionResult`. Its client separately
advertises the Queue-owned `queue_create`, `queue_collections`, `queue_rename`,
`queue_move`, and `queue_clear` contract; these are no longer top-level Host
command variants. `QueueCreate { name }` allocates a Queue-owned ordinary UUID.
Other collection operations require existing collection identities; an empty collection persists across cleanup and
restart. Stored `QueuedSubmission` packages carry `queue_id`, never a scheduling
session. `QueueStart { queue_id, session_id }` explicitly selects the open Host
session; its durable drain unit remembers the collection while the session owns
FIFO scheduling and child settlement. `QueueAutostart` edits collection mode only
and never creates or infers a session. Resume/abandon require explicit session
selection. Queue retains its unresolved item references. Host restart preserves
the session identity and admission receipts, not an old live drain; neither
component automatically replays work.

Queue submission database format is v7; Host snapshot v2 and Broker endpoint
format v3 are incompatible with previous formats. Old formats are rejected, not
migrated. Broker/Host protocols are v9/v25 respectively. Mailboxes can be used
by direct submissions with no session. At dispatch, an opted-in invocation receives the common-envelope
`mailbox:{socket_path,invocation_id,session_id?}` binding. The socket is Mailbox’s
consumer address, not Host administration; the ID and optional session are the
admitted execution’s immutable references. Host leaves `config` opaque. Incoming
Host submissions may not preselect this binding. With `mailbox:false`, Host
neither supplies a binding nor modifies configuration.

### Independent mailbox component (Host v33 / Mailbox v5)

Host starts and supervises [Mailbox](../mailbox/README.md), using its public socket
interface. Select its executable with `--mailbox-bin PATH`; omission uses
`MRC_MAILBOX_BIN`, then `mrc-mailbox` on PATH. There is no executable scan or
fallback on failure. The child lease covers all consuming executions and ends at
Host shutdown. A runtime without Host can start the same component.

Host allocates exact-instance runtime mailboxes before launching an opted-in activity and binds the consumer socket into its request. The attached consumer publishes its actual identity and live contract. After process settlement Host releases local lane ownership and attempts retirement. It preserves the retirement result separately in `ActivityInfo.mailbox_retirement`; a retirement warning does not keep a locally stopped owner active.
The generic queue and SSH-route implementation no longer live in Host. Run owns
steering/reasoning payload definitions. Old typed `control`, `controls` and
`list_controls` operations are removed in favor of the generic relay above; consumer
`read_controls`, `ack_controls`, `close_controls`, and `route_controls` are removed.

Submit invokes Mailbox `route { instance_id, connection }` before an SSH Run and
supplies the returned consumer-visible path. Only the mailbox consumer listener
is forwarded, never Host's control socket. Configuration is interpreted in the
mailbox service's environment, not inferred across SSH hops. Forwarding survives
Submit's process replacement and is retired on execution completion or shutdown.
Unknown/closed instances reject provisioning; repeat requests reuse the same live
route, while conflicts/dead routes do not trigger replacement or retry. Observer
disconnect does not abandon allocation. See Mailbox for limits and trust boundaries.

`ActivityInfo.live_source` exposes the allocated set reference. `live_sources`
lists actual session execution sources; `live_discover` relays Mailbox snapshots
without holding Host state across the wait. `live_submit` checks exact membership
and relays opaque owner commands. A set can contain additional component instances,
not only the activity's initial consumer. Completed activities are not live
submission targets; closure and retirement remain distinct from process outcome.

`live_observe` and `live_release_submission` retain exact discovery membership checks,
including retained closed members. Release ends only that terminal reply's
retention; it neither cancels work nor changes the instance. Host does not apply
the embedded owner's domain operation. Both exchanges run outside the Host state lock.

Coordinated Host, Mailbox, Submit, Run and callers built against Host v31 are
required. No installation, service restart, database migration or reset is implied.

A service launcher can pass `--units-path /absolute/path/host.units.json` separately from `--socket`. The parent directory must exist. Existing service units may continue to use the socket-adjacent ordering store. Point the new argument at the existing store to retain sessions when changing socket location. Stop the previous Host before rebinding its stores.
