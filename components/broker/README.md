# mrc-broker

Independent persistent receiving endpoints with bounded **live** fanout and optional
process-lifetime output collection. It owns
socket lifecycle and producer/consumer connections. Its separate registration
coordinator advertises client-supplied selection/scope through Host; transport
does not interpret selection, session, model or execution semantics.

```sh
mrc-broker --directory "$HOME/.local/state/mrc/broker"
```

The parent must exist. The service creates the directory at 0700 or requires an
existing private directory owned by the current user. Keep paths short enough for
Unix sockets (Linux sockaddr_un has 108 path bytes). One advisory lock protects
this broker instance. `control.sock` is the control endpoint; `out-ID.sock` receives
producer records. Target IDs are validated ASCII identifiers; paths never come
from unconstrained path fragments. `describe --json` describes the service.

Control uses one LF JSON request (`protocol:"mrc-broker"`, `version:7`, command):

| Operation | Fields | Reply |
| --- | --- | --- |
| open | target_id | opened with target_id and socket_path |
| attach | target_id | attached, then new output records on that connection |
| list | none | desired endpoint labels, including degraded/pending deletion |
| configure_collection | target_id, enabled, optional max_bytes | collection_configured with collection metadata, or null when disabled |
| read_collection | target_id, collection_id, offset, max_bytes, wait_ms | collection_read with base64 bytes, next_offset and collection metadata |
| register | target_id, host_socket, select, scope | registered with target_id, socket_path and current Host registration reference |
| delete | target_id | deleted after Host unregister and owned endpoint cleanup |
| expose | target_id, export_id, export | exposed with target_id, export_id, socket_path |
| route | target_id, socket_path, connection | exposed with allocated export_id and remote socket_path |

Open is idempotent. Desired definitions are atomically saved in `targets.json`
(version 2); output collection is not part of these durable definitions. Client detach does not remove an endpoint or
its advertisement. A maintenance pass restores missing/failed listeners at the same
path and reconciles advertisements with Host, using bounded control exchanges.
It never replaces a live foreign listener, non-socket file, or symlink.
Failures leave intent retained and are reported as degraded; they do not retire an
endpoint. Existing consumer subscriptions survive an in-process listener restoration.
Broker restart requires consumers/producers to reconnect, without replay.
There is no fixed endpoint-count limit or endpoint-definition store byte cap.
Opening and registering receivers is subject to actual allocation and filesystem
availability, not an admission quota. List replies still use the service's 128 KiB
reply byte bound; this does not limit receiver creation or restoration.
Endpoints persist until explicitly deleted: an idle or disconnected receiver is
not evidence that its owner or retained output is obsolete. Deletion removes the
owned listener, collection, Host registration and exports before retiring the
definition; pending deletions are reconciled after restart.

Register retains the Host socket, selection and scope alongside the endpoint,
then fills in its socket path and advertises through ordinary Host Register.
An explicit Register replaces the Host address, selection and scope with the
supplied configuration. Old saved declarations do not veto a new Host address.
Broker withdraws the previous live registration (or releases its presence when
unused), without deleting the endpoint, listener, collection or exports. Cleanup
failure is reported but an unavailable previous Host does not block registration
with the requested Host. The saved replacement is used after restart.
Delete first persists deletion intent, then unregisters from Host, stops owned
exports, and releases the endpoint. Interrupted deletion is retried across restart;
it never restores the deleted endpoint. Repeating Delete is safe. An unavailable
Host yields `registration_unavailable`; the pending intent remains, rather than
pretending that no change occurred. A client can retry the same operation.
Open failures may likewise retain desired endpoint intent; List and Delete expose
and retire it explicitly.

Socket paths are Host registration keys. Existing `target_id` values are merely
Broker-local endpoint labels used for filenames, attachment and frame validation;
registration generation references fence stale removal and dependent submissions.

Producers connect to returned output paths and send bounded `mrc-output/2` frames.
The broker verifies the selected target ID, independently frames concurrent writers,
and forwards each complete frame to current consumers. It does not merge records,
interpret payloads or deduplicate equal selections. There is no replay on attach.

[Communication](../../docs/communication.md) explains receiver lifetime and dispatch. A self-managed receiver
maintains its listener and advertises directly to Host through the same contract.
Broker maintains one owner presence per Host, covering all its endpoint selections.
CLI detach does not release that presence. The Broker retains a dedicated Unix
connection independently of endpoint/SSH coordination. Maintenance re-advertises
desired declarations after connection loss or Host restart; connected reconciliation
sends no renewal or repeated advertisement traffic. Graceful Broker shutdown releases
its owned presence sets but preserves durable endpoint definitions. Crashes are
handled by connection closure, not expiry. Host performs no socket-health probes.

Presence maintenance emits `host_owner_registration` diagnostics on connection
or error-kind transitions, with the Host address, native error and structural
endpoint/selection counts. Repeated failures of the same kind are suppressed
until the state changes. Reconnection preserves the existing desired receivers;
it does not infer that disconnected definitions are obsolete or retry work.

## Optional output collection

Collection is **off by default for every endpoint**. After `open`, a client can
explicitly enable it before submitting work. This is Broker control configuration,
not a global daemon flag or a change to the runtime profile:

```json
{"operation":"configure_collection","target_id":"worker","enabled":true,"max_bytes":67108864}
```

These examples are the `command` object inside the normal correlated Broker
request envelope (`protocol:"mrc-broker"`, `version:7`, `request_id`, `command`).
The successful reply includes a fresh `collection_id`. Retrying enable with the
same bound returns that collection unchanged; a different bound returns
`collection_conflict`, requiring explicit disable before replacement. Lost
acknowledgements must not cause a blind disable/re-enable, which would destroy data.

Broker collects the exact validated LF-terminated Output frames in ingress order,
including when nobody is attached. This is payload-neutral: diagnostics, text,
results and other selected Output surfaces use the same mechanism. It does not
select extra producer output, interpret outcomes, or replace the Error archive.
Enablement starts collection at the Broker's processing boundary; earlier output
is not recovered. Ordering within each producer connection is preserved; concurrent
producers have no additional causal ordering guarantee.

Read incrementally through ordinary control requests:

```json
{"operation":"read_collection","target_id":"worker","collection_id":"<returned UUID>","offset":0,"max_bytes":65536,"wait_ms":1000}
```

The reply contains `data_base64`, `offset`, `next_offset`, and a collection snapshot.
Offsets count original bytes, not encoded characters. Reads can split a JSONL frame;
clients concatenate bytes and frame records themselves. Reuse `next_offset` for the
next call. Reads are non-destructive and independent across callers. The collection
ID fences cursors after disable/re-enable; stale IDs return `collection_changed`.
An offset beyond the retained prefix returns `invalid_cursor`. Disabled collection
returns `collection_disabled`; a missing/deleting endpoint returns `not_found`.

`max_bytes` is 1–65,536 bytes per read; `wait_ms` is 0–30,000 milliseconds. At the
current tail, reads wait for data, collection stop, disable/delete, service shutdown,
or the deadline. Available bytes return immediately. An empty read **does not mean
activity completion**. Neither collection size nor Host process exit establishes
that every final Output record arrived. Output remains best-effort; counts describe
only valid records actually received by Broker, not missing upstream publications.

Storage is a private anonymous file in the Broker directory (0600), not an
unbounded memory buffer. `max_bytes` defaults to 64 MiB and is bounded at 256 MiB
per endpoint. Collection retains a **prefix of whole
records**. The first record that does not fit stops retention; it and every later
record count as dropped. `stopped:"limit"` or `stopped:"write_failed"`, along with
`observed_records`, `dropped_records` and `retained_bytes`, makes collection loss
explicit. Live fanout continues even after collection stops. Storage creation/read
failure returns `collection_unavailable`; native failures use normal reporting.

Disable explicitly to release storage:

```json
{"operation":"configure_collection","target_id":"worker","enabled":false}
```

Deleting the endpoint also releases collection and wakes pending readers. Client
detach does not. Collection and its enablement survive in-process listener
restoration, but **not Broker shutdown or restart**. Anonymous files are released
on process exit, with no crash leftovers to replay. After restart, collection must
be explicitly enabled again and receives a new ID. This is check-back collection,
not durable history. Ordinary `attach` remains live-only and never replays collected
records. Broker control is version 9; rebuild its callers together, with no protocol
fallback.

## Owned output exports

`route` provisions a producer address for an existing receiver:

```json
{"operation":"route","target_id":"viewer","socket_path":"/broker/out-viewer.sock","connection":{"ssh_binary":"/usr/bin/ssh","config_file":"/home/me/.ssh/config","destination":"server1"}}
```

The supplied local path must match the Broker-owned endpoint identity. Broker
allocates a fresh private remote directory under `/tmp`, a remote listener and a
private local SSH control path. Neither socket name belongs in a runtime profile.
An `exposed` response returns the allocated `export_id` and **remote** `socket_path`
after OpenSSH acknowledges forwarding. A live export for the same receiver and
connection is reused. This is setup confirmation, not proof of consumer attachment
or future producer health. Remote `mkdir`, `rm` and `rmdir` are required; only
Broker-generated UUID paths enter those fixed commands.

The client delegates preparation to Submit, which resolves the runtime once,
requests the required routes and freezes returned addresses in each output target's
`producer_sockets` map, keyed by emitter identity. The ordinary `socket_path` remains
the receiver identity and default local producer address. The shared Output publisher
chooses one address for its emitter; it never publishes to both. This supports any
component using the common output contract, not only Execute. Selected surfaces,
fields, framing labels and fanout semantics are unchanged.

The explicit `expose` operation remains available for separately commissioned
infrastructure. Its `export` object uses Wire's SSH Export contract; local and remote
paths may differ. Its `exposed.socket_path` is also the remote listener address.
It never provisions or replaces an existing remote directory.

Broker owns masters independently of requesting clients and later attachments.
Export ownership lasts for the life of the Broker process. The 128-export bound
includes exports whose cleanup is in progress. Setup failure is
`export_unavailable`; all error replies carry an explicit `effects_uncertain`
boolean. Precondition rejection is false; a failed forwarding attempt or lost
existing export is conservatively true because remote setup/cleanup is not
confirmed. Submit and the CLI preserve this fact, not service stderr. No reconnect
or replay is performed. Lost acknowledgements
must not trigger automatic retries. Earlier acknowledged exports can remain owned
if a later preparation step fails. Delete removes the endpoint's exports; graceful
shutdown stops owned masters and cleans allocated remote namespaces. No recursive
removal or unrelated socket unlink is used. Cleanup failure is explicit. Crash,
forced termination or lost SSH connectivity can leave an unconfirmed namespace;
new allocations use fresh names rather than trying to reclaim it.

After Broker restart, the next prepared submission commissions fresh routes.
When an SSH master exits, Broker retires that export and reports its target,
export ID and observed exit status. Other exports, local attachments and active
collections continue. Cleanup of the old namespace runs independently and reports
any uncertainty against the retired export. A later `route` request can commission
a fresh address. Previously issued producer addresses keep their original meaning.

Remote sshd must allow StreamLocal forwarding. SSH uses strict
host-key checking, batch authentication, no agent forwarding and acknowledged
forward setup. Gate callback exports and component invocation endpoints are
separate concerns.

To exercise export loss with a temporary Broker and synthetic SSH peers, run
`python3 tests/components/broker/broker-export-loss.py --broker /path/to/mrc-broker`.

An opt-in isolated real-SSH test (requires Python 3 on the remote) is:

```sh
python3 tests/ssh/broker-routes.py --broker /path/to/mrc-broker \
  --submit /path/to/mrc-submit --ssh-config /path/to/ssh-config \
  --destination server1
```

It starts only a test-owned temporary Broker, checks automatic Submit provisioning,
local/remote delivery, export reuse, receiver identity rejection and cleanup. It
makes no provider requests and changes no runtime profiles or installed services.

## Deployment boundary

Host control is v7; Broker control is v7 (opt-in collection and explicit error uncertainty). Broker endpoint storage remains v2;
no conversion is needed for existing v2 endpoint definitions. Stop services and
settle runs, then rebuild/install Host, Broker, CLI and Run together (and Setup if used).
Remove the obsolete `--registrations` option from mrcd service definitions and
archive its old registry file without importing it. Host starts with no live presence;
Broker restores its desired receivers and re-advertises them under fresh presence.
Submit, Broker tooling and other Broker control clients must also be rebuilt for
v7; an old reply without uncertainty is rejected, never treated as a confirmed
failure. Older protocol versions are rejected. Session/State data and personal preferences are
unchanged. A build does not install binaries or restart services.

## Read-only endpoint inspection

Control `list` returns the existing bounded set of endpoint IDs. Control
`inspect {target_id}` returns an `endpoint` reply with local ingress readiness,
consumer attachment availability, deletion intent, configured advertisement
(selection/scope and Host socket), and bounded SSH export process observations.
Missing IDs return `not_found`; inspection never creates or restores an endpoint.

Advertisement is durable **intent**, not proof of live registration at Host.
Scope describes applicability, not exclusive session ownership or an admitted run's
frozen targets. Producer ingress and consumer Attach are different interfaces;
SSH process liveness is not remote reachability. These are point-in-time facts.
The request bound stays 64 KiB; replies are bounded to 128 KiB to accommodate a
registered declaration plus export facts. The explicit exposure response now returns the remote listener address.
See [endpoint tools](../tools/broker/README.md) for the bounded Gate client path.

The reverse-forward process and allocated-namespace mechanics are shared with
Runtime Gate through `mrc-invocation`'s optional `forward` module. Broker still
owns its output exports and fanout; Gate separately owns callback exports.
Neither service imports the other's implementation.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

`delete` may supply `expected_collection`. Under the same coordination boundary
as deletion, Broker refuses a present endpoint with a different or unavailable
collection identity. An absent endpoint is already settled cleanup and returns
`deleted`. This allows an explicit release after lost acknowledgement without
replaying a model operation or removing a newer collection. Collection identity
is still process-lifetime state; a Broker restart cannot certify the old collection.
