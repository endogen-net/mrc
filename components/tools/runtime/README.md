# Host-backed runtime tools

`mrc-tool-runtime` exposes `runtime_submit`, `runtime_read`, and
`runtime_release`. `mrc-runtime-client` is its one-shot runtime-side composer.
It is not a daemon and owns neither activities nor collected bytes.

```text
model → Execute → mrc-tool-runtime → runtime adapter → Gate (target: runtime)
                                                       → mrc-runtime-client
                                                           ├─ Host
                                                           └─ Broker
Host → ordinary Submit → ordinary runtime execution
runtime Output → Broker collection
```

The executor may be remote. Only the tool's prepared Gate binding is needed on
that host; it does not connect to Host/Broker or open their private stores.
Existing Gate provisioning handles executor placement. Host and Broker remain
independent: Host is not a diagnostic collector or Broker client.

## Goal-aware submission

`runtime_submit_goal` takes only an explicit `goal` selector (`{"id":"…"}` or
`{"name":"/projects/…"}`) and `prompt`. It submits a new independent mrcd unit
in that Goal's **existing associated Host session**. It neither steers nor
cancels the current interaction, adds a Queue item, nor waits for execution.
Consolidation and earlier units finish first. A missing association, inactive
Goal, or failed Goal lookup is an explicit failure; no session is provisioned
and no uncertain submission is retried.

Add the optional trusted `goals` binding to `ClientConfig` (inside `runtime` for
the model adapter):

```json
"goals": {
  "endpoint": {"command":"/absolute/mrc-goal","args":["invoke"]},
  "config": {"database_path":"/absolute/goals.sqlite"},
  "tools": {"type":"goal","directory":"/absolute/tool-profiles","default_profiles":[]}
}
```

The client reads Goal only to resolve its ordering association and stable ID.
Ordinary Goal-aware Submit resolves current runtime/model/account/effort,
working path, tool profiles and Context at dispatch, not at admission. The
configured model actor remains the submitter. The optional binding does not
make standalone runtime submission or Host depend on Goal. Goal's public
command must be reachable by this client; the configured Submit endpoints and
profile directory must be valid on the Host executor.

The result uses the existing admission/collection handle. Acceptance is not
execution or completion. Run publishes the prompt through `conversation.input`
when execution begins; the attached CLI follows Host-confirmed same-session
successors and renders it without a second client-side prompt injection.

## Goal consolidation

`runtime_consolidate_goal({"goal":{"id":"GOAL_ID"}})` requests the same dedicated
Submit `consolidate` operation used by the CLI. A name selector is also accepted.
It resolves the Goal's existing Host session, pins the stable Goal ID, and admits
an independent FIFO unit. Submit resolves fresh Goal/runtime/tool settings at
dispatch. The caller remains model-attributed; no normal prompt, CLI mailbox,
Queue item, new session, or service provisioning is involved.

The result is an admission/output handle, not completed consolidation or
Understanding publication. Work waits behind the current interaction in that
session: return from the current interaction instead of waiting for it to finish.
Use `runtime_read` for later observation and `runtime_release` after settlement.
Never automatically retry uncertain admission. The existing runtime Gate target
and configured Goal binding are reused; no new route is needed. Matching Runtime
adapter/client binaries and refreshed tool discovery are required to expose the
new operation to a model.

## Archived failure diagnostics

Pre-dispatch input/configuration rejections (including a missing Goal binding)
return a correlated product with `result_complete:false` and `error`, alongside
the known `rejected` diagnostic/exit 2. They do not dispatch a downstream call.
Execute delivers this as an ordinary tool outcome so the model may correct it;
malformed envelopes and unobserved/uncertain exchanges remain failures.

The focused cross-adapter and real Run/Execute regression uses explicit rebuilt
binaries, private settings/state directories and a synthetic Turn, not a provider:

```sh
python3 components/tools/runtime/tests/tool_rejection_check.py --bin-dir /absolute/binary/directory
```

It requires Run, Execute, the Runtime/Broker clients and the Runtime, Queue,
Understanding, Broker, Files, Code, Git, Exec, Goal, State and Error tool binaries.

The immediate caller retains this composer's stderr through ordinary Invocation
and the selected Error destination. Runtime error reports identify the tool
operation and owner-selected resource/control inputs (for example Queue/item,
Goal selector, session, or read handle), not the prompt or complete configuration.
Failed Host/Broker exchanges record the service/socket binding, service request
ID, exchange phase, configured timeout, elapsed duration, write-confirmation
facts, and observed reply-byte count. A canceled read's byte count is unknown,
not zero. A completed local write does not prove remote acceptance or safe retry.

Native I/O kind, errno and source chains are retained. Decode failures retain structured validation
location while explicitly excluding reply bytes and decoder text that can echo
private payloads. Service rejection records retain the dependency code and link
the owner's report. Terminal failure facts preserve known recovery identities,
read cursors and positive submission/release receipts; an absent receipt does
not establish that the effect did not happen. These facts are diagnostic evidence,
not new recovery or retry policy.

Investigators should retrieve the terminal report and follow explicit cause and
observation references. A same-trace listing is not necessarily the full causal
chain: a dependency can own a separately correlated operation. Neither Output
collection nor a functional tool product substitutes for this Error archive.

The focused archive regression uses real private Error, Invocation, Host,
Broker and Submit components, with a controlled public Host-socket fault proxy:

```sh
python3 components/tools/runtime/tests/archive.py /absolute/binary/directory
```

It reconstructs failures through Error's public `list`, `get` and `read_raw`
operations, without using the client transcript. Required binaries are
`mrc-error`, `mrc-observe`, `mrcd`, `mrc-broker`, `mrc-submit`, and
`mrc-runtime-client`. No credentials or installed services are used.

## Operations

`runtime_submit` takes `prompt`, a saved `runtime` profile name, and an optional
Host `session_id`. It does not resolve Goals. An explicit session selects ordered
execution; omission uses the invoking runtime's explicitly bound current session,
if present. Neither is a State history scope. No arbitrary executable, socket,
credential or actor is accepted as a model argument.

The composer validates an ordinary Submit request, opens a dedicated Broker
receiver, **explicitly enables collection before admission**, registers it with
activity scope, and requires that registration in Host admission. It returns
`submitted: true` only after a matching Host acknowledgement. Submit is launched
by Host, not by the tool. Preparation/provider failure can occur after admission;
`submitted` does not promise an answer or successful application outcome.

```json
{"prompt":"Inspect the project and report findings.","runtime":"default-custom"}
```

The returned `handle` contains `invocation_id` and `collection_id`.

Submissions enable Host's existing activity-control mailbox, including without a
session. With Host tools selected and routed, send `activity_steer` using the
handle's invocation ID, a fresh submission ID and text. Run consumes steering at
its supported model boundary, not by interrupting provider/tool calls. Acceptance
is not application; never automatically retry uncertain submissions or controls.

Execute binds the session through the tool's ordinary declaration
`host_session_config: "runtime.current_session_id"`. This is explicit execution
context, not discovery through a Goal or tool-name special handling. Independent
follow-up submissions queue as new units; they never inherit a Flow/Queue child's
parent ownership privilege.

`runtime_read` reads collected bytes and queries Host for process status. It
queries both owners even if one is unavailable, preserving the available half
as an explicitly incomplete tool result:

```json
{
  "handle":{"invocation_id":"<uuid>","collection_id":"<uuid>"},
  "offset":0,
  "max_bytes":65536,
  "wait_ms":1000
}
```

Read from `next_offset` on the next call. Bounds are 1–65,536 bytes and
0–30,000 milliseconds. No periodic evaluator or configurable polling service is
created. Calls are independent; collection and execution continue between them.

`data_base64` represents exact collected JSONL bytes. Chunks can split records
and UTF-8 characters; concatenate decoded bytes before parsing. Collection
metadata exposes retained bytes, stopped collection, and dropped-record counts.
The receiver selects all Output kinds, including the runtime's result surface,
not diagnostics alone. This is Output collection, not Error evidence archival.

Host process exit, application result, and output collection are separate facts.
`result_complete` describes this **tool operation**, not the activity's success
or complete stream delivery. A successful read can show a still-running activity
or an overflowed collection. Do not infer a successful answer from exit 0 or
infer stream completion from silence; later reads remain valid after exit.

`runtime_release` accepts the handle and deletes the dedicated endpoint and its
collection after Host confirms settlement. Read needed output first. Release is
not cancellation: use the existing `activity_cancel` tool for that, and wait for
settlement before releasing. Host still owns its ordinary bounded activity
inspection history.

## Identity and uncertainty

The trusted configuration requires `actor_id`. Every submitted interaction uses:

```json
{"kind":"model","id":"runtime-model"}
```

The value comes from configuration, not the model. It is carried in the ordinary
Submit input into Run/State recording; it does not change provider message roles.
No actor-specific behavior or storage partition is added to Host, Broker,
Artifact, or Error. Durable history still requires the selected runtime to enable
State recording; the tool does not silently add recording to a runtime.

The activity UUID is derived from the originating trace and request ID, before
Gate dispatch. It is preserved as `invocation_id` even if no valid Gate receipt
arrives. This is correlation/recovery information, **not an automatic retry or
replay mechanism**. Never resubmit on an uncertain acknowledgement. Inspect the
identified activity first. An unacknowledged submission can have run.

After collection setup, partial products also retain the collection handle.
Before that, the receiver ID is deterministically `runtime-<invocation_id>`;
use Broker's public inspection/control operations to investigate incomplete
setup. Failed preparation/admission does not silently delete collected evidence.
A missing Host activity is not proof that nothing ran (restart/eviction exists).
Cleanup of such exceptional cases is explicit through the public contracts.

Broker collections are process-lifetime bounded prefixes: restart loses them,
not a durable history service. Existing collection limits apply (default 64 MiB,
maximum 256 MiB per receiver). Unused collections must be explicitly released;
Broker's normal endpoint-count limit applies. Host admission capacity is unchanged
and includes the calling activity if it is itself Host-managed.

## Installation and selection

The suite Makefile and `./install` include both new executables. They are **not**
automatically exposed in default tool profiles. Select `mrc-tool-runtime` in an
explicit tool profile, configure it, and allow Gate target `runtime`:

```json
"runtime": {
  "command":"/usr/local/bin/mrc-runtime-client",
  "args":["invoke"],
  "cwd":null
}
```

Gate's timeout ceiling must admit the composed exchange budget: default tool
settings request 100 seconds (`6 × timeout_seconds + 40`). This is a bound on
the tool exchange, not a runtime execution deadline.

The tool configuration (inside that profile's entry for its executable) is:

```json
{
  "runtime": {
    "host_socket_path":"/home/me/.local/state/mrc/host/control.sock",
    "broker_socket_path":"/home/me/.local/state/mrc/broker/control.sock",
    "submit_endpoint":{"command":"/usr/local/bin/mrc-submit","args":["invoke"]},
    "submission":{
      "output_mode":"stream",
      "setup_endpoint":{"command":"/usr/local/bin/mrc-setup","args":["invoke"]},
      "auth_endpoint":{"command":"/usr/local/bin/mrc-auth","args":["invoke"]},
      "consolidate_endpoint":{"command":"/usr/local/bin/mrc-consolidate","args":["invoke"]}
    },
    "runtime_directory":"/home/me/.config/mrc/runtimes",
    "tools":{
      "type":"profiles",
      "directory":"/home/me/.config/mrc/tools",
      "profiles":[{"name":"programming","expected_revision":null}]
    },
    "actor_id":"runtime-model",
    "timeout_seconds":10,
    "collection_max_bytes":67108864
  }
}
```

Paths are illustrative—use the deployment's actual public configuration paths.
`tools` uses the existing Submit selection contract: for standalone submissions,
select explicit profiles or a snapshot instead of Goal-derived selection.
`runtime_directory` is Setup's profile directory (empty uses its standard path).
`runtime_gate` is protected preparation output, never saved in tool configuration.

Socket paths must be reachable in their actual consumer contexts. In particular,
Broker must reach `host_socket_path` to register its receiver. The normal supported
arrangement colocates the composer, Host and Broker; separated placements need
existing explicit forwarding. `submission.output_broker`, when provided, is the
Broker endpoint visible to Submit; otherwise the composer supplies its own Broker
path. No extra tunnel manager or local fallback is introduced.

For remote Execute, install the tool/adapter there and select the Gate route using
ordinary runtime configuration. Host-side executable paths stay host-side.
Coordinate Broker/control-client protocol versions before deployment. This tool
requires collection-capable Broker control v7 and compatible Submit/Run/State
actor contracts (State schema 11). It never migrates operational data itself.

## Private verification

Build outside the source tree if desired:

```sh
export CARGO_TARGET_DIR=/tmp/mrc-runtime-tool-target
for c in tools/runtime tools/host host broker runtime-gate execute; do
  cargo build --locked --manifest-path "components/$c/Cargo.toml" || exit
done
cargo test --locked --manifest-path components/tools/runtime/Cargo.toml
cargo test --locked --manifest-path components/wire/Cargo.toml
python3 components/tools/runtime/tests/acceptance.py --bins "$CARGO_TARGET_DIR/debug" -v
```

The acceptance harness uses private real Host/Broker/Gate/Execute processes and a
deterministic Submit-boundary worker. It covers detach/check-back, final Output,
model input provenance, incremental reconstruction, disabled/overflowed/stale
collections, active-release refusal, missing Host, protected model arguments,
and lost admission acknowledgement without retry. Goal-backed submissions are
covered through both Gate and the direct client: submit, inspect, steer, observe
pending controls, acknowledge through a fixture consumer, settle, and release.
Standalone submissions remain without a control binding. It does not call a provider,
modify credentials, or establish a live remote deployment.

## Linked callers

The crate also exposes a direct async library entry, `invoke_direct`, accepting a parsed
client request, reporting context and caller-owned cancellation. It uses the same Host /
Broker composer as `mrc-runtime-client`, without installing signals, spawning an adapter,
or requiring Gate. Wizard uses this entry from its built-in dispatcher. The standalone
Gate adapter and client binaries remain available for ordinary runtime tools.

## Submission Queue composition

The same `mrc-runtime-client` executable and linked library accept the nine
[Host submission Queue operations](../queue/README.md). Select `mrc-tool-queue`
to expose these tools; `mrc-tool-runtime` continues to advertise only its three
runtime tools, avoiding duplicate names when both profiles are selected. Both
use Gate target `runtime` and the same trusted client configuration. Queue adds
reuse ordinary submission construction, with a Host control binding for steering,
without provisioning a live receiver at enqueue time.
