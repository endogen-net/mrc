# Mailbox

`mrc-mailbox` is an independently usable, runtime-managed service for delivery to
exact live component instances. It has no Host, Goal, State, Submit or model
execution dependency. It is not a durable task queue or a permanently installed
system daemon.

Run owns the meaning and application timing of steering and reasoning controls in
[its public contract](../wire/src/interfaces/run.rs). Mailbox accepts opaque JSON
objects; it does not recognize, advertise, approve or execute Run commands.

## Starting and ownership

```sh
mrc-mailbox --socket /private/runtime/mailbox-owner.sock \
  --consumer-socket /private/runtime/mailbox-consumer.sock --lease-stdin
```

Both paths must be absolute, with existing private parents. Existing sockets are
never replaced. Listeners are mode 0600. Stdout returns one startup `ready` product
containing those addresses, then carries no unsolicited messages. Stderr uses
ordinary Reporting and Invocation observation.

With `--lease-stdin`, the runtime keeps stdin open; EOF requests orderly shutdown.
SIGINT/SIGTERM also request cleanup, independently of that lease. Shutdown stops
accepting connections, finishes accepted exchanges, retires owned SSH exports and
removes its sockets. No service restart or command replay is automatic. Killing
the service does not establish that its consuming executions stopped.

The optional `mrc_mailbox::client::Process` adapter starts the executable, validates
bounded startup readiness and owns that lease. It communicates through the public
interface, not shared queue state. Other runtimes can use the executable/socket
contract without the Rust adapter. Neither consumer nor runtime must use mrcd.

Host starts one child service. `mrcd --mailbox-bin PATH` selects its executable;
omission uses `MRC_MAILBOX_BIN`, then `mrc-mailbox` on PATH. There is no sibling
executable scan or failure fallback. Host remains responsible for its own sessions,
admission, activity supervision and Queue coordination.

## Protocol

[`mrc-mailbox` v7](../wire/src/interfaces/mailbox.rs) is one LF-terminated JSON
request/response per Unix connection. Requests identify `request_id`, correlation
`trace_id`, and a typed delivery operation. Responses echo correlation and may
reference the owner's original Error report. `describe --json` publishes generated
request/response schemas. No arbitrary shell command is accepted.

| Operation | Purpose |
| --- | --- |
| `create` | Allocate a service-issued `mailbox_id`, bound to semantic `instance_id`, component and optional set |
| `create_set` | Allocate a service-issued discovery `set_id` |
| `close_set` | Stop membership creation, retaining discovery facts |
| `remove_set` | Release a closed, empty set; never cascade into member removal |
| `submit` | Enqueue opaque command with stable `submission_id` and exact interface/version |
| `respond` | Consumer publishes a correlated terminal owner result or structured owner failure |
| `observe` | Owner reads/awaits the existing receipt and promised outcome; maximum wait 1000 ms |
| `release_submission` | End exact submission observation; pending receipt-only delivery survives until consumption, while owner replies require a terminal outcome |
| `inspect` | Observe pending and acknowledged submissions without consuming them |
| `await_consumption` | Bounded owner observation, waking on acknowledgement/closure; maximum wait 1000 ms |
| `read` | Consumer reads pending messages; `finish_if_empty` atomically closes an empty queue |
| `ack` | Consumer acknowledges an all-valid set of submission IDs atomically |
| `close` | Close delivery without severing the transport carrying the reply |
| `retire` | Owner closes delivery and retires SSH exposure after execution settlement |
| `remove` | Explicitly end retention of a closed queue after successful route retirement; no tombstone |
| `route` | Provision/reuse an SSH-visible consumer socket for an existing open instance |
| `ping` | Endpoint responsiveness, not command applicability |

`create` returns `created {mailbox_id, instance_id}`; `create_set` returns
`created_set {set_id}`. References are `{service_id: UUID, allocation: nonzero u64}`.
Queues and sets share a checked monotonic allocator within a fresh service
incarnation. Callers cannot select or recreate an address. Allocation never wraps.
Every queue operation carries `mailbox_id` as well as `instance_id`; bindings,
discovery members/cursors and outcome correlations carry the exact reference.
Missing or released addresses return `not_found`, including after service
replacement at the same socket path. Absence is not proof of non-delivery.

`instance_id` is an explicit semantic live-instance identity, not the root correlation trace
shared by every descendant. Run currently uses its exact activity invocation ID.
Other component instances require their own bindings; nothing silently inherits
Run's mailbox. Messages are selected by exact instance, not drawn from a shared queue.

Owner and consumer listeners use the same protocol. Only the owner listener allows
create, submit, inspect, consumption observation, retirement and removal. The remote forward
exposes the consumer listener, not the owner listener or Host's control socket.
This separation is not per-instance authentication: socket access uses the existing
trusted-user boundary, and resource/instance/submission IDs are references, not secrets.

## Semantics and limits

- Pending commands retain submission order. Reusing an ID with exactly the same
  payload returns the existing receipt, including after closure; changing its
  payload is rejected. No adapter automatically retries an uncertain exchange.
- At most 64 submissions and 1 MiB of request bytes plus reserved owner-response
  capacity are retained per queue, including acknowledged submissions. The service
  has a 16 MiB aggregate request/response-capacity budget. Requests/responses are
  frame-bounded; acceptance reserves the advertised response capacity atomically.
- Acknowledgement alone retains consumption facts. The requester explicitly ends
  retention with `release_submission`. For receipt-only work, release may precede
  acknowledgement: pending delivery, bytes and deduplication remain until ack,
  then the record is freed. Release does not assert consumption or application.
  Observation after release is unavailable; absence never proves non-delivery.
- Consumption acknowledgement is **not** application, persistence or completion.
  Run still records where selected before acknowledging, and emits its existing
  application facts through Output. Run controls remain receipt-only; diagnostic
  Output is never interpreted as a reliable command response.
- Consumer closure retains the tunnel long enough to deliver its reply. The runtime
  retires exposure after execution settlement. Retirement serializes with pending
  allocation, and a retired instance cannot reopen its route.
- The service permits 4096 retained queues, 65536 retained discovery sets and
  128 simultaneous exchanges. These are current-resource admission bounds,
  not service-lifetime completion limits. No removed-ID population is retained.
  All state is process-local; restart recovers none of it. Host explicitly removes
  members and then their set at its existing completed-activity eviction boundary.
- Closure retains accepted messages/outcomes. `remove` explicitly ends owner
  retention, including unread outcomes; it is not consumption or acknowledgement.
  Failed route retirement prevents release and preserves the resource. Successful
  removal wakes observers; they see a prior valid snapshot or `not_found`, never
  a replacement. No timer, janitor, automatic replay or service restart is added.

## Abandoned observations and reply delivery

A client may leave a pending `discover`, `observe` or `await_consumption`
request. A full socket hangup ends that client's wait. A client that closes
only its write side can still receive the reply. Accepted mutations finish,
including a `read` that requests `finish_if_empty`.

Mailbox emits a correlated `observer_disconnected` warning when it observes a
read-only disconnect. The report identifies the operation, request, resource,
delivery phase and any native error. It excludes the command payload. A failed
mutation reply carries `control_transport_failed` and preserves uncertainty
about its delivery and effects. Clients can inspect the existing submission.

## Local and SSH

Local consumers receive the consumer socket path. For SSH execution, Submit asks
that service to `route` the exact instance using the execution endpoint's explicit
SSH configuration. Mailbox reuses shared Invocation socket forwarding and owns the
export across Submit's process replacement. Run sees only an execution-valid Unix
socket; it contains no SSH policy.

Separate machines need separate forwarded endpoints, all of which may lead to the
same consumer listener. SSH configuration, executable and credentials must be valid
in the mailbox service's environment. No arbitrary multi-hop reachability is inferred.
Provisioning failure prevents launch; there is no local-path substitution.

## Verification

`cargo test --manifest-path components/mailbox/Cargo.toml` checks the real standalone service,
including instance separation, opaque payload preservation, roles, limits, atomic
acknowledgement/completion, consumption observation, socket ownership and shutdown.
Run's steering/reasoning transport integrations use this real service without Host.
Submit's private loopback-SSH harness additionally exercises hosted local/SSH
execution, controls during an in-flight provider request, retirement and cleanup.
No deployment or cross-machine test is implied by loopback verification.


## Attached consumer descriptions (v2)

`PublishDescription` lets the trusted consumer attach a bounded (64 KiB),
immutable `{component, interface, version, schema, response?, max_response_bytes?}` live contract to its exact
instance before reading. `Describe` is an owner-side operation. The schema uses
explicit `x-mrc-command` annotations; Mailbox stores it without implementing
payload semantics. Missing descriptions are unavailable, not guessed from the
runtime's future executable configuration. Host-created queues initially use the
lifecycle label `runtime`; publication supplies the actual attached component.
The component and schema cannot be replaced for that instance.

## Correlated owner outcomes (v4)

Each exposed operation declares `x-mrc-outcome: receipt_only` or `owner_reply` in
its request schema. A reply-promising contract also declares `response` with
`x-mrc-operation-results` schemas and a `max_response_bytes` bound (256 bytes to
256 KiB, including the serialized outcome wrapper). Callers validate result values
against these owner schemas. Mailbox checks framing, identity, capacity and lifecycle,
not domain result shape.

`respond` is consumer-listener-only. It carries `{mailbox_id, instance_id, submission_id,
interface, version, operation}` correlation and either `result {value}` or
`failure {code, uncertain, report_id}`. Publication atomically records consumption;
an earlier `ack` alone never satisfies a promised reply. An identical response
is idempotent while open; conflicting, unsolicited, oversized, receipt-only or
late responses are rejected without substituting a result.

`observe` is owner-listener-only and read-only. It returns the exact correlation,
closed/consumed facts, response promise, and optional terminal outcome. A bounded
wait without an outcome, or closure without an outcome, means unobserved—not
success or a fabricated owner failure. Disconnect does not consume an observation.
Results remain readable across closure/retirement until `remove` or service loss.
They are process-local, not durable across restart. Reconnect observes using the
original submission identity; no adapter automatically resubmits.

`finish_if_empty` does not close a queue while an accepted reply remains outstanding.
An explicit lifecycle close may end it without a result. Closed queues retain their
response reservations until removal; reads and acknowledgements do not recycle them.
Host relays observation without knowing the consuming component's variants.

## Runtime discovery sets

The runtime requests `create_set {}` and receives a fresh service-issued `set_id`,
then attaches exact instances using `create {instance_id, component, set_id}`. Unscoped mailboxes remain usable
with `set_id: null`. Only the actual consumer publishes its live description;
submission before publication fails with `conflict` rather than being buffered
against an assumed future consumer.

Owner-side `discover {set_id, after, wait_ms}` returns a complete replacement
snapshot with a set-scoped monotonic cursor. Publication, membership, closure and
removal change the revision. Observations can wait at most 1000 ms. Unknown,
cross-set and future cursors fail explicitly. Each set permits 64 members and
1 MiB serialized discovery data; oversized mutations reject before publication.

`close_set` irreversibly withdraws the set and rejects new members/publications/
submissions. It does not cancel consuming processes, erase accepted messages or
prove non-delivery. Retiring each member still releases its exports. Set IDs are
never reissued: closed empty sets are explicitly released with `remove_set`,
and a service restart uses a fresh incarnation.
Discovery is process-local and authoritative, not reconstructed from Output.

Host exposes this through `MailboxDescribe` and records retirement separately
from process exit (`pending`, `retired`, or `failed` with uncertainty). Run's two
existing live commands do not promise terminal command results; delivery and
consumption receipts must not be promoted into application or task success.

### Version 5: explicit confirmed-reply release

Before v7, `release_outcome` on the requester/owner socket accepted an exact `LiveCorrelation`
only when a terminal owner outcome exists. It removes that submission's retained
request, outcome and capacity reservation without changing the instance identity.
It rejects pending replies, receipt-only work, mismatched correlations and consumer
socket callers. Observation and deduplication for that ID end at release: never
reuse it, and never infer non-execution from its subsequent absence. Lost/unobserved
replies remain retained; nothing is evicted or replayed. Release failures are
cleanup facts, separate from already-received domain outcomes. The current
v6 contract required matching Mailbox v6 / Host v34 callers; retained correlations
now also include the service-issued `mailbox_id`.

### Version 6: explicit resource reclamation

Service-issued queue/set references replace caller-chosen delivery addresses and
lifetime tombstones. Close, route retirement and explicit retention release remain
separate. Existing activity UUIDs remain correlation metadata; endpoint placement,
SSH forwarding ownership and Submit composition are unchanged. Wizard attachment
v6 and matching common-envelope binding consumers are required. Legacy stored
bindings reject; no fallback, migration, re-resolution or replay is automatic.

### Version 7: one submission-retention lifecycle

`release_submission` replaces `release_outcome`; there is no legacy alias.
Exact correlation and owner-listener checks apply to both delivery forms.
Owner-reply work still rejects release until a terminal result/failure exists.
Receipt-only work may release before or after consumption. Releasing pending
work only ends observation; it never cancels delivery or frees pending capacity.
Its record is deleted atomically with the later consumption acknowledgement.
Once physically released, observation and duplicate detection end; never reuse
or replay a released submission ID, including after an uncertain release reply.

One-shot CLI and model control callers explicitly relinquish future consumption
observation after confirmed acceptance. CLI's retaining `call` remains available
for callers managing observation/release themselves. Host Queue stop observes
consumption first, then releases that receipt. Queries remain read-only. Failed
release is reported separately from already-known delivery or domain results.
Matching Mailbox v7 / Host v35 and rebuilt callers are required; resource binding
shapes and Wizard attachment v6 are unchanged. No timer, janitor, replay or larger
capacity limit is introduced.
