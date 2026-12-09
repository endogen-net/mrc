# Host activity, steering and reasoning tools

A narrow runtime integration, not another runtime manager:

```text
Execute -> mrc-tool-host -> mrc-runtime-invoke -> Runtime Gate
                                             -> mrc-host-client -> mrcd
```

This package builds two one-shot executables. `mrc-tool-host` supplies model tool
metadata and uses the existing Execute-owned Gate adapter. `mrc-host-client`
translates the component exchange to Host's public control protocol on the Gate
machine. Neither imports Host implementation code. Gate stays domain-independent;
Host owns discovery, activity state, goal association and supervised cancellation.
The two entries share their private framing, delivery and contract adaptation.

## Operations

- `host_units`: `input: {goal_id}`. Read Host-local unit ordering: active owner,
  FIFO waiters, interruption ID and previous execution references. Waiting does
  not mean execution has started; interrupted does not establish settlement.
- `host_resolve_interruption`: `input: {goal_id, expected_interruption}`. Explicit
  restart administration: archives and abandons an interrupted owner, then permits
  waiting units to dispatch. Never replays the abandoned unit or certifies external
  work stopped. Requires deliberate authorization; do not retry an uncertain reply.
  This is separate from mechanical `flow_recover` and from activity controls.
- `activity_list`: `input: {goal_id?, after_id?, limit?}`. One bounded Host page,
  default/max 16; returns `activities` and `next_after` without scanning all pages.
  Activities include their optional goal association and process settlement facts.
- `activity_inspect`: `input: {invocation_id?}`. Returns the named activity and
  `output_targets`: the exact target IDs, producer-ingress paths and selections
  frozen at admission. This is not a query of current registrations, endpoint
  availability, or delivered output. List pages remain compact.
- `activity_controls`: `input: {invocation_id?}`. Read-only mailbox snapshot:
  `closed`, ordered `pending` messages, and `acknowledged` submission IDs.
- `activity_cancel`: `input: {invocation_id?}`. Returns `cancel_requested` with
  `requested: true` if Host requested cancellation, or `false` if already exited.
  This is **not** confirmed cancelled settlement; inspect afterwards when needed.
- `activity_steer`: `input: {invocation_id, submission_id, text}`. Submits steering
  to an explicit activity mailbox; returns `steering_requested`, not application.
- `set_reasoning_effort`: `input: {effort}`. Requests reasoning effort for subsequent
  model invocations in the invoking run; returns `reasoning_requested`, not application.

For inspection/control-status/cancellation, an omitted activity ID requires an explicit trusted `current_activity_id` binding.
Neither the tool-call trace nor the latest event/goal activity is assumed current.
No new automatic context injection is introduced. Callers without a trusted
current reference must supply an activity ID, discovered explicitly if necessary.
Concurrent runs never cause an implicit choice.

Valid common envelopes rejected for missing/invalid operation arguments return a correlated incomplete product (`result_complete: false`, `error.code: "invalid_request"`) and a correlated rejected report, with exit 2. This lets Execute deliver the rejection as model-visible tool data without stopping the interaction. Invalid common envelopes/framing do not establish correlation or return a product; no rejected request contacts Host or Gate.

A missing activity is `not_found`. Host's bounded completed-activity retention is
not durable execution history. `exited`/exit zero is a process fact, not evidence
that a model answered successfully; retained application outcomes belong to State.

## Steering an ongoing interaction

`activity_steer` constructs Run's steering payload and uses Host's generic
`mailbox_submit` relay to the standalone Mailbox service. All three arguments
are required: the target activity UUID, a fresh submission UUID for this instruction,
and nonblank text (at most Run's 1 MiB UTF-8 limit, also subject to the component's
whole-request byte bound). It does not infer a target from the invoking trace or
`current_activity_id`, start another interaction, or cancel current work.

```json
{
  "invocation_id": "22345678-1234-4234-8234-123456789abc",
  "submission_id": "32345678-1234-4234-8234-123456789abc",
  "text": "Investigate the failing test before making further changes."
}
```

The result preserves both IDs. Keep the submission ID when investigating an
uncertain acknowledgement; do not automatically retry or invent a new ID for
that same instruction. Mailbox owns same-ID deduplication and conflicting-content
rejection. Unknown activities and unavailable/closed mailboxes reject explicitly.
A missing or invalid reply after dispatch is uncertain, not proof of no effect.

Host acceptance is not Run application. Run applies steering at its next supported
model boundary, without interrupting an in-flight provider request or tool call.
Mailbox acknowledgement is also not proof that the requested task succeeded.
This addition does not expose consumer-only read/ack/close mailbox mutations.
Use `activity_controls` with that invocation ID to inspect the same mailbox.
The one-shot `activity_steer` and `set_reasoning_effort` calls end their receipt
retention after confirmed acceptance. This does not cancel pending delivery or
wait for consumption/application; their IDs disappear once consumed. Release
failure preserves the known `delivery: accepted` fact and reports release as
unconfirmed, without resubmitting the command. For retained consumption
observation, use the native Host submission/observation/release operations.
It uses Host `MailboxInspect`, which relays Mailbox `Inspect`. It does not issue consumer `Read`, `Ack` or `Close`: inspection does not consume, acknowledge, or close anything.

- An ID in `pending` was accepted but has not been acknowledged by the consumer.
- An ID in `acknowledged` was consumed. For Run steering, acknowledgement follows
  confirmed conversation persistence. It does not prove a subsequent provider
  request completed or that the instruction's intended task succeeded.
- Reasoning controls may be acknowledged before the next normal boundary applies
  the setting; this snapshot is not an effective-settings query.
- `closed` prevents new controls; it does not imply all pending messages applied.
- An absent or released ID is not proof of non-delivery. Unknown activities or activities
  without a mailbox return `not_found`; snapshots disappear with Host restart or
  completed-activity eviction. Use State for durable interaction history.

The read is a bounded snapshot, not a watcher or automatic polling loop.

Rebuild both package executables. The existing explicit `host` Gate route and
tool configuration are reused; tool profiles/routes are not changed automatically.
There is no Host protocol or storage version change for this addition.

Verification: `cargo test --manifest-path components/tools/host/Cargo.toml`, Wire tests,
and `python3 tests/components/tools/host/steering.py --bins /absolute/private/bin`.
The acceptance test starts private Host/Gate processes and uses a deterministic
mailbox-consumption fixture, not a provider/model interaction.

## Model-selected reasoning

The runtime profile's `execution.dynamic_reasoning` boolean defaults to `true`.
Set it to `false` to omit `set_reasoning_effort` from the model's available tools
for that run. Manual CLI reasoning changes remain available. This option does
not install or configure the Host tool; the existing bindings are still required.
Direct Run callers use `config.dynamic_reasoning`.

```json
"execution": {
  "dynamic_reasoning": false
}
```

`set_reasoning_effort` is an ordinary tool call. Its only argument is `effort`,
using the existing Turn levels: `none`, `minimal`, `low`, `medium`, `high`, `xhigh`,
`max`, `ultra`. It can accompany data gathering, edits, or tests in the same batch.
Run processes the entire batch before preparing the next invocation with the
latest accepted effort. No evaluator, mandatory assessment, extra evaluation
invocation, or automatic adjustment is added. The provider must support the
requested level; this tool does not add a provider capability map.

Unlike inspection/cancellation, this operation always targets the invoking run:
its common-envelope `trace_id` is propagated by Run and Execute and identifies the
Host activity. There is no model-supplied target and no use of the optional
`current_activity_id` binding. A tool-call `request_id` is required; the client
derives a stable submission UUID from the activity and call identity for Host's
existing idempotent control contract. No retry is introduced.

The result confirms Host acceptance, not Run application. Run owns the setting,
applies it at the next normal invocation boundary, emits `run.control.applied`,
and sends it to Turn through ordinary request settings. The current response,
retries, tool execution, Goal definition, session preference, and subsequent runs
are unchanged. Missing or closed mailboxes reject explicitly. A lost reply after
a control write is uncertain; do not automatically retry.

There is no new runtime route: rebuild/install **both** `mrc-tool-host` and
`mrc-host-client`. Existing Host Gate/tool bindings discover the new operation on
fresh catalog preparation. Rebuild/install the CLI for the corresponding diagnostic
presentation. No Host, Gate, or Execute behavior change is required. Run owns the model-tool availability option.

## Explicit configuration

### Relating an activity to live output

1. Use `activity_list` with an explicit goal filter, then `activity_inspect` with
   the chosen invocation ID. Do not implicitly choose among concurrent activities.
2. Compare the returned frozen `output_targets` with Broker `endpoint_list` /
   `endpoint_inspect`. A local match requires the same producer-ingress path in
   the same machine namespace; target IDs alone are not globally unique.
3. If the matched endpoint supports attachment, use Broker `endpoint_read` with
   explicit limits. It reads subsequent output only, potentially shared with
   other activities. Preserved trace IDs allow explicit activity correlation;
   the endpoint itself is not thereby exclusively owned by the goal.

An admitted path may be gone, self-managed, or belong to another Broker. Remote
forwarding paths require an explicit known export relationship, not path/name
guessing. Missing matches stay unavailable; never replace them with currently
applicable registrations. These tools do not create or retarget receivers.

Host control is v26; Mailbox is v2. Deploy matching Host and all
Host-protocol clients together after settling admitted work. No live deployment
or configuration changes are performed by these tools' build/test steps.

### Service bindings

Build with `cargo build --locked --manifest-path components/tools/host/Cargo.toml`, or the
root Makefile. The default suite includes both binaries. Build/install Execute
and its `mrc-runtime-invoke` helper together. No service or personal configuration
is modified by building.

Register the following target in the desired Gate's existing `targets` map:

```json
"host": {
  "command": "/usr/local/bin/mrc-host-client",
  "args": ["invoke"],
  "cwd": null
}
```

In trusted Execute configuration, include the tool executable in `paths`, set
`runtime.gate_sockets.host` to that Gate's socket, and configure:

```json
"tool_config": {
  "/usr/local/bin/mrc-tool-host": {
    "host": {
      "host_socket_path": "/home/USER/.local/state/mrc/host/control.sock",
      "timeout_seconds": 10
    }
  }
}
```

Replace the example Host path with the actual path **on the Gate machine**.
Optionally bind `host.current_activity_id` from trusted activity context. It is
not inferred from static profile configuration and must not become a stale global
"current" value. Execute supplies reserved `runtime_gate` automatically; a direct
tool caller must explicitly provide `{adapter_binary, socket_path}` there.
Direct `mrc-host-client invoke` calls use the `host` object itself as `config`.
Model inputs cannot override bindings or submit arbitrary Host commands.
Gate/Host access remains trusted per-user capability, not a model sandbox.

## Delivery and failure

Both entries expose side-effect-free `describe --json` and common one-LF framed
`invoke`, rejecting unknown/duplicate fields before effects. Wire owns schemas
and validation. Required correlated products return on stdout; hosted outer
`result_delivery: "targets"` uses the normal selected output targets. Optional
lifecycle/error/result publication uses shared Output, not the control mailbox.
The tool uses existing Broker, Run, Turn, Submit, and CLI contracts; the CLI
separately presents effective invocation settings.

Host exchanges have a total 1–300 second deadline (default 10), including connect,
write, bounded read and EOF. The Gate deadline allows the Host exchange plus
bounded result delivery. Request/product limits are 1/16 MiB; native Host replies
use Host's existing 2 MiB bound. IDs, page bounds/filter/order, protocol version,
reply kind, correlation, complete framing and channel/process settlement are
checked. No raw diagnostics or configuration are relayed as component records.

Disconnect/malformed reply/timeout after sending cancellation or a reasoning
update is uncertain—not
proof of non-delivery. No retry, replay or fallback to a direct Host connection
is performed by the model tool. Closing the tool exchange cleans up the owned
adapter/Gate child; it does not undo a cancellation already delivered to Host.
Cancelling the invoking activity can interrupt its own tool reply. There is no
detached confirmation task; inspect from another activity/controller if needed.

## Verification

```sh
cargo test --locked --manifest-path components/tools/host/Cargo.toml
cargo test --locked --manifest-path components/wire/Cargo.toml
# Also build host/, runtime-gate/, and execute/ in debug, then:
python3 tests/integration/runtime/runtime-host.py
sh tests/installation/make-install.sh
```

The acceptance harness uses private temporary sockets and actual Host, Gate,
Execute, adapter and tool processes. It covers goal-filtered pagination, retained
catalog routing, ordered reasoning controls, closed-mailbox rejection, explicit
current selection, cancel versus settlement, self-cancel,
missing/exited activities, and invalid/lost/oversized/timed-out replies. It also
regresses the adapter's short-reply flush-before-exit requirement. Binary paths
can be overridden with `--host`, `--gate`, `--execute`, `--adapter`, `--tool`, `--client`.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).


The existing `mrc-host-client` also advertises explicitly exposed native Host
service commands projected from `components/wire/host/src/host.rs`, including named
Queue collection operations. Internal presence/admission/child/reservation and
recording-recovery paths remain restricted to their existing composers. Native
results are correlated Host public replies. This does not expand model-tool
privileges or replace the existing trusted-current-activity rules.
