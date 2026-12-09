# mrc-flow

An explicit, sequential **prepare → execute** path over the existing Queue.
Flow is a client-level composer, not a second queue, model engine, or new daemon.
It also retains the independently usable finite-template `validate` / `execute`
operations described below.

## Use the existing Queue

Add ordinary prompts to Queue as usual. Then either start ordinary Queue execution,
or select existing item IDs for Flow. There is no separate Flow task definition,
acceptance-criteria input, verifier, verdict, or automatic correction loop.

1. `flow_create` selects stable Queue invocation IDs **in Queue order**. It stores
   references and reserves those items, starting paused. Queue remains the sole
   owner of prompts and submission packages; Flow does not copy them into its store.
2. `flow_start` schedules one Session-backed Host unit and returns admission acceptance
   without waiting. If the launching interaction holds the Session, the worker waits
   for it to settle. Host owns ordering and worker/child lifetimes.
3. Immediately before each item, Flow activates its existing Queue package and
   submits a **read-only preparation** interaction through a Host-owned Flow child and Submit’s public executable. It requests inspection of relevant source, documentation, public
   contracts, examples, facts, constraints and focused implementation checks.
4. Preparation returns bounded supportive Markdown with concrete references. Flow
   saves that material and its preparation activity/State trace in its private store
   **before** the child exits or the worker dispatches execution. Preparation
   itself need not write files. It must not edit the project, run effectful commands,
   change configuration, submit work, or manage services. This is a model instruction,
   not a filesystem sandbox or a tool-name filter; the selected tools are unchanged.
5. A fresh execution interaction receives the **original queued prompt**, the saved
   supportive material, and its source trace. The material supplies findings, not
   authority to replace or expand the task. Submit prepares its normal fresh context.
6. After a complete correlated Run result and confirmed successful Host settlement,
   Flow acknowledges that same Queue item and moves to preparation of the next.
   Completion means execution finished, **not independently verified correctness**.
   Normal compilation and focused tests can still be part of implementing the task.
7. Once all items succeed, Flow releases the owner's Queue completion receipts,
   publishes completion, and deletes its plan, preparation material and references.
   `flow_list` then omits it and `flow_status` no longer finds it. Failed, paused,
   blocked or uncertain work remains available; it is not cleared as success.
   If final cleanup fails, the record remains and an explicit continuation can
   finish cleanup without dispatching another model interaction.

Queue and Flow store outstanding work, not history. State keeps the recorded
preparation and implementation interactions through normal Submit/Run recording.
Their structured execution submission origin is `path.flow`, carrying `flow_id`,
`item_id` and `phase` (`preparation` or `implementation`); ordinary Queue origin
remains `path: "queue"`. Actor identity remains the configured model identity.
This does not rewrite older State records or delete task output files.

Preparation uses the native structured output contract:

```json
{"outcome":"ready","material":"Relevant source: src/example.rs::entry. Observed facts, constraints, references, and useful checks…"}
```

An explicit `decision_required` outcome retains the question and gathered material,
pauses/blocks Flow, and does **not** execute or remove the item. Flow never interprets
reasoning text or guesses a decision. Investigate the material through `flow_status`;
explicit recovery can abandon that preparation before a separately authorized start.
A fresh preparation is required after this reset. Update applicable instructions or
resolve the decision before starting again.

Queue owns packages and reservations. Flow owns only item references, preparation
material, execution phase/progress and interaction references. Host owns process
lifetimes; State owns interaction history. Broker output is optional and is not completion evidence.
Flow stores the supportive handoff, not a duplicate transcript. Flow retains its
Host turn across sequential preparation/execution children. Original selections,
including explicit model and execution output format, remain in the Queue package;
only preparation requests its own structured answer format.

### Queue inspection and editing

Existing Queue tools/CLI inspect work while Flow runs or is paused. Selected items
show `reserved`; the current one shows `reserved current`. Ordinary draining cannot
consume these reservations, and Host process settlement alone cannot remove them.
Remaining reserved items can be edited/deleted/restored through existing Queue
operations. The current item's prompt cannot be edited or deleted. Deleting a
selected remaining item stops Flow when it reaches it; it does not silently skip
work. Unselected items are not consumed. Flow neither starts ordinary Queue draining
nor changes autostart. Existing reservation-release constraints are unchanged;
pausing or recovery does not release reservations back to ordinary execution.

### Controls and model access

| Tool operation | Input | Effect |
| --- | --- | --- |
| `flow_create` | `queue_id`, `session_id`, `steps: [{item_id}]` | Reserve existing pending Queue items; create paused execution bookkeeping |
| `flow_start` | `id` | Start a Host-supervised worker |
| `flow_pause` | `id` | Prevent further submissions; dispatched work finishes |
| `flow_continue` | `id` | Continue after the previous worker settles |
| `flow_recover` | `id`, `expected_worker` | Abandon a paused/blocked attempt locally; leave paused |
| `flow_status` | `id` | Read phase, supporting material, finished items and references |
| `flow_list` | optional `queue_id`, `after_id` | Read at most 16 execution records |

A Flow stores independent `queue_id` and `session_id` selectors. Queue reservations
and reads use the Queue; Host unit/child scheduling uses the Session. Its UUID
alone identifies every stored Flow record after creation. List filtering does not
change record identity. No organizer lookup or storage access is involved.

`mrc-flow invoke` implements these ordinary component operations. `describe_tools`
with empty input/config returns the seven definitions without storage or services.
Model calls follow:

```
Execute → mrc-flow tool adapter → Execute invocation helper → Gate target flow
        → mrc-flow public controls → Host / Queue / Submit executable
```

Register `/usr/local/bin/mrc-flow` with `args:["invoke"]` in an explicitly selected
tool profile and configure Gate target `flow` to invoke that executable. Trusted
configuration is `{"flow": CLIENT_CONFIG}`; Execute supplies `runtime_gate`
from the runtime's ordinary `execution.runtime.gate_sockets.flow` route. These
are the same profile, route, and Gate target declarations used by other
service-backed tools; Flow has no additional permission switch or discovery path.

Once the component envelope is valid, invalid operation arguments or configuration
return a correlated incomplete product with `error.code: invalid_request` and a
terminal rejection report. Malformed envelopes do not establish correlation.
Downstream helper, Gate, and component failures preserve their code, uncertainty,
and report references; Flow's terminal report links the retained causes. Correlated
component failure products also preserve their explicitly public, bounded error
message. Unsupported Flow storage reports its actual and required format without
claiming uncertain effects; it is rejected before any operation is dispatched.

Model arguments cannot inject a store path, endpoint, or actor. Worker/model
interactions use the configured model identity, never a synthesized user identity.
Direct non-tool callers supply `CLIENT_CONFIG` without Gate. See
[client configuration](#client-configuration-example),
[tool-profile fixture](../../tests/components/flow/fixtures/tools.json),
and [Gate target](#gate-configuration-example).

The worker endpoint must be local to Flow's database. Submit/Run/tool placements
retain ordinary remote semantics. Host counts the worker and its sequential child
as one scheduling unit, including at `--max-active 1`.

### Diagnostics

The background worker publishes structured facts through Host-selected Output,
component `mrc-flow`, kind `data`, surface `progress`. Output owns selection,
transport and bounded best-effort delivery. No handoff body is broadcast.
The public `interfaces::flow::Progress` identifies Flow, Queue, Session, worker, item, phase,
finished count, child/preparation/execution traces, explicit decision requirement
and report references. Events cover start, phase change, dispatch, preparation
retention, committed item completion, completion, pause, interruption and blocking.
CLI owns prompt-safe themed labels such as `<flow 1/6: preparing>`,
`<flow 1/6: prepared>`, `<flow 1/6: implementing>` and
`<flow 1/6: finished · 1/6 finished>`. Output is live projection, not an Error
archive or State history. Required failures remain original Reporting evidence.

### Pause, failure, restart and recovery

Pause prevents further submissions at the next boundary. Dispatched interactions
finish and their outcomes are retained before the worker exits. Consult the worker's
Host reference to distinguish a pause request from settled execution.

Flow's private SQLite store is **format 4**. Earlier plans are rejected
without mutation or automatic migration; their phases cannot safely be reinterpreted.
No existing saved Flow, Queue package, reservation or retention mode is rewritten.
Use an explicitly configured new format-4 store for new work; existing reservations
still need deliberate reconciliation through public owners before reuse.

Nothing starts automatically after restart. Explicit continuation can observe an
admitted interaction through its retained activity identity and committed Flow state rather than rerun it. Admission
intent is persisted before effects. Lost acknowledgements, missing activity identities, malformed
preparation, failed/incomplete interactions or uncertain Queue completion stop and
retain references. Blocked work is not retried by `flow_continue`.

For a paused attempt, read status and pass its observed `expected_worker` to
`flow_recover`. This mechanical local transaction takes the worker lock, archives
attempt references/material/failure reports, clears active job/worker slots
and the blocker, and leaves Flow paused. Finished progress and ready material are
preserved; decision-required material is archived and resets to fresh preparation.
No Host/Broker history lookup, Queue mutation, collection release, process stop,
replay or start occurs. Reset does not certify that an old child has stopped.
An explicit later start is a separate authorization; inspect partial work first.
A stale generation is rejected; repeating the same recovery does not append history.
Recovery history is bounded to 16 attempts without pruning.

Every child requires both a complete correlated Run result and confirmed successful
Host process settlement—not exit 0 alone, silence, reasoning or diagnostics. Optional Output loss does not affect completion. Missing required stdout results
stop Flow without consuming the item. The child commits its validated result
before successful exit; the worker requires both that commit and Host settlement. Error retention
continues through the caller's ordinary Invocation observer.

Host uses protocol v20 and the submission Queue store is format 6; Flow
never opens Queue's database. Changed Flow tool/status/progress contracts require
coordinated client/worker/CLI rebuilds. Old workers are not upgraded in place.
No installation, service management or saved-data migration is implied.

Preparation material is bounded to 4096 UTF-8 bytes; up to 128 steps and 16
recovery attempts fit the 4 MiB state limit, including worst-case JSON escaping.
List pages contain at most 16 records and at most 8 MiB of serialized statuses.
Queue completion receipts are retained by Queue, Flow owner, and item identity;
repeating an acknowledgement confirms bookkeeping and never executes a model.

## Build and tests

```sh
cargo build --locked --manifest-path components/flow/Cargo.toml
cargo test --locked --manifest-path components/flow/Cargo.toml
mrc-flow describe --json
```

`tests/plan_acceptance.py --bins /absolute/debug/bin-directory` uses private real
Host, Broker, Gate and Execute processes and deterministic Submit/Run fixtures.
It checks sequential prepare/execute, durable referenced material, explicit
user-decision stops, existing Queue reservations, original selections, pause/continue,
interruption without replay, strict preparation decoding, recovery and lost admission
acknowledgements. It is not provider-backed acceptance or proof of read-only tool use.

## Finite template operations

`validate` checks a caller-supplied finite template without invoking dependencies;
`execute` runs it sequentially. These operations remain independently usable and
store-free. Inputs declare template/bindings and an explicit Run endpoint with
transient credentials. Dependency requests use public component contracts; selected
Output propagates explicitly. Run owns provider interaction and budgets. Flow checks
product identity/completeness and settlement; exit 0 with `result_complete:false`
is incomplete, not successful work. SIGINT/SIGTERM settles owned invocation resources
without claiming rollback or remote settlement. There is no implicit replay or retry.

See the [component frame](../../docs/component-frame.md) and
[Error architecture](../../docs/error-architecture.md).

A child also commits a bounded failure receipt containing certainty and primary
report references. The worker uses it after observing the child's Host settlement;
a transport failure while inspecting Host cannot be replaced with a definite child
outcome. A failed child identity is never invoked again. Explicit recovery archives
its report references before resetting the active attempt. The complete internal
child request is checked against Flow's 4 MiB input bound before Host admission.

The Flow executable adapter separately observes process exit and pipe EOF. If a
launcher exits while a descendant retains its output pipe, settlement is bounded
and reported uncertain rather than leaving the worker waiting indefinitely.

## Client configuration example

```json
{
  "database_path": "/home/me/.local/share/mrc/flows.sqlite",
  "worker_endpoint": {
    "command": "/usr/local/bin/mrc-flow",
    "args": [
      "invoke"
    ]
  },
  "runtime": {
    "host_socket_path": "/run/user/1000/mrc/host.sock",
    "broker_socket_path": "/run/user/1000/mrc/broker.sock",
    "submit_endpoint": {
      "command": "/usr/local/bin/mrc-submit",
      "args": [
        "invoke"
      ]
    },
    "submission": {
      "setup_endpoint": {
        "command": "/usr/local/bin/mrc-setup",
        "args": [
          "invoke"
        ]
      },
      "auth_endpoint": {
        "command": "/usr/local/bin/mrc-auth",
        "args": [
          "invoke"
        ]
      },
      "consolidate_endpoint": {
        "command": "/usr/local/bin/mrc-consolidate",
        "args": [
          "invoke"
        ]
      }
    },
    "runtime_directory": "/home/me/.config/mrc/runtime",
    "tools": {
      "type": "profiles",
      "directory": "/home/me/.config/mrc/tools",
      "profiles": [
        {
          "name": "default",
          "expected_revision": null
        }
      ]
    },
    "actor_id": "flow-model",
    "timeout_seconds": 10
  }
}
```

## Gate configuration example

```json
{
  "socket_path": "/run/user/1000/mrc/gate.sock",
  "targets": {
    "flow": {
      "command": "/usr/local/bin/mrc-flow",
      "args": [
        "invoke"
      ],
      "cwd": null
    }
  },
  "max_connections": 16,
  "max_timeout_seconds": 300
}
```
