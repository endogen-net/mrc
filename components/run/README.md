# mrc-run

## What it is

An independently installable coordinator for one prepared model/tool interaction. It sequences provider turns and tool calls until a final answer, failure, cancellation, or limit.

## Recorded positions and facts

When recording is selected, Run marks steering with the completed-call count
at consumption and dates recorded results with `recorded_at_ms` (Unix time,
milliseconds). This is the recording time. A tool can have finished earlier.
The normal settlement adds the trace, configured workdir when present and
the number of distinct paths for which Files reported applied effects when
positive. Omission makes no assertion about worktree changes. A per-call
directory override can differ from the Run workdir.

The original conversation stores the results. The [State tool](../tools/state/README.md)
can select earlier calls even after all their items leave the live input windows.
For a captured Git patch, Run includes `retrieve_patch` only when Artifact
acknowledges the corresponding file in that call's capture slot.

## Tool-family admission

Run checks required/tool-less Gate families against the complete Execute catalogue,
not executable names. Direct tools do not advertise routed families. A mismatch
keeps the existing `tool_family_missing`/`tool_access_conflict` rejection before
Turn, including empty selections, and now emits a linked workspace report naming
the target, declared access and advertised families through ordinary Reporting/Error.
Setup uses the same Run-owned rule for pre-execution catalogue checks; it does not
weaken admission or substitute discovery for live acceptance.

## Optional work budgets

Windowed history requires a callable reader, not only a discovered catalogue entry. Run rejects `max_tool_calls: 0`, `max_turns: 1`, `settings.tool_choice: "none"`, an allowed-tools selection excluding the reader, or a forced unrelated function with `history_reader_unusable` before dependency execution or any provider call. A reader request requires another turn in Run's existing loop before tool execution; a one-turn budget cannot service it. It does not override settings, silently switch history policy or force retrieval. Non-windowed runs may still prohibit tool use.

`max_turns` and `max_tool_calls` are optional caller-selected budgets. Omission or
JSON null allows natural completion without a work-count limit. A finite
`max_turns` must be positive; a finite `max_tool_calls` may be zero, meaning no
tool execution (not unlimited tools). Explicit budgets still stop before effects
whose results cannot be consumed within the remaining turn budget. They do not
retry or roll back effects. Cancellation and explicit duration budgets remain
separate. Submit carries the selection unchanged; the CLI displays a count limit
only when one was selected. Setup's starter profile no longer supplies 6/8 limits.
Existing saved numeric budgets retain their meaning; they are not rewritten.

### Endpoint exit and final stream drain

Run observes direct endpoint exit concurrently with the exchange. Once the child
is reaped, unfinished stdin/stdout/stderr handling has a separate two-second
final-drain phase. Expiry reports `endpoint_post_exit_drain_uncertain`, preserves
received bytes and the known exit, and closes pending pipes. Run never signals
the old PID after reaping or claims that descendants/remote effects have stopped.
Existing cancellation/cleanup paths remain separate; still-running endpoints do
not acquire a new work deadline. No incomplete exchange is automatically replayed.

### Cooperative cancellation and session ordering

Run distinguishes stopped session work from unknown external effects. When a
cancelled provider Turn reports a correlated terminal cancellation, exits
normally, and finishes its streams without escalation or I/O failure, Run can
emit `cancel_work_stopped: true` in its own terminal report after final recording
settles successfully. This is an owner report fact, not a success response or a
claim that a provider request was rolled back. The cancelled result and any
external-effects uncertainty remain intact. Host can use the fact, together with
its own supervision and retirement checks, to release a direct unit's ordering
lane for an independent prompt. Forced termination, incomplete exchanges and
failed recording do not qualify; nothing is automatically retried.

## What it consists of

Ephemeral conversation and run/turn identities, sequencing and limits, endpoint transport, result/evidence composition, and cancellation handling.

## What it produces

One common JSON response with a compact Run-owned result containing texts, counters,
run identity, optional carry-forward context, and a recording receipt. Ordinary
completion does **not** duplicate replay history, provider replies, tool exchanges,
or artifact indexes. Those are independent evidence, not conversational answers.

State recording still receives canonical conversation and execution evidence before
settlement. `recording.interaction_id` identifies the retained interaction for
reads through the configured State interface; tool capture bytes remain behind
existing Artifact references. Selected Turn/Execute products also remain available
through ordinary output targets. Without recording or a collecting receiver, there
is no implicit durable evidence archive.

Direct diagnostic callers can explicitly request `config.include_evidence:true`
(default false). The result then contains a separate `evidence` object with `history`,
`interaction_items`, supplied-input counts, `artifacts`, `model_responses`, and
`execution_responses`. Model replies retain each validated Turn envelope verbatim,
including usage and provider details; malformed replies remain exchange facts, not
valid products. Setup's bounded runtime verification explicitly requests this data.
Normal Submit/CLI use compact completion.

`completed` requires a structurally completed turn with no calls. Empty text is a
valid completion; Run does not judge whether the answer is useful or sufficient. Failure/cancellation is not rollback and may leave effects uncertain.

## Live command descriptions

Run's discovery v2 `describe --json` declares `owner: "run"` on its independent
contract and lists its supported live interface in `live_interfaces`. The live
schema comes from the same `RuntimeControl` builder used by the consumer and
instance descriptions. `LiveDescription::capabilities()` projects owner, access
mode, interface/version, exact-instance targeting, receipt semantics and the
existing payload schema. Supported-live metadata contains no available instance
or route and does not activate commands. The former nested `x-mrc-mailbox`
extension and its projection have been removed.

Host's generic relay has no Run command allowlist; the consumer owns command
validation. Live steering and reasoning application boundaries are unchanged.
General correlated live-query results and runtime-wide live discovery are not
introduced by this metadata migration.

### Cooperative pause and position

The live interface accepts `pause` and `resume` controls. Run applies them at
model and individual tool boundaries, allowing an in-flight operation to finish.
Pause is distinct from cancellation and may not park a Run that already has its
final answer. While parked, Run waits through the existing Mailbox, accepts
resume and other controls, and remains cancellable by Host. It does not create
a replacement interaction or replay a dispatched call. Steering and reasoning
changes encountered between tools remain deferred until a model boundary.

Run publishes a compact position to its existing control mailbox: applied phase,
pause state, turn, dispatch count and, when known, next call number/name. Raw
arguments and results remain in State. This separates observation of an applied
boundary from control acceptance and avoids creating another tool-evidence store
in Host. CLI notices reflect parked/resumed boundaries; a pending request alone
does not prove the phase changed.

## Mailbox control failure evidence

Run reports failed mailbox exchanges through Reporting on stderr, using
`control_exchange_failed` observations linked from the terminal Run failure.
The Run-owned outcome remains `dependency_error`. Reports identify the activity,
fresh control request UUID, operation (`read_controls`, `ack_controls`, or
`close_controls`), and failed phase. Native I/O kind/errno/message, timeout phase
and deadline, EOF/size facts, decoder locations, correlation mismatches, and
Host rejection codes are preserved where available. A correlated Host rejection
also retains its report reference and authoritative uncertainty.

Request payloads and reply bodies are not logged: replies may contain pending
steering text. Native JSON syntax errors are retained; shape errors retain safe
stage/location/category rather than value-bearing decoder messages. Disabled
controls remain disabled. The five-second deadline, cancellation/model-boundary
semantics, and acknowledgement ordering are unchanged. No exchange is retried;
Reporting and the immediate caller retain responsibility for report delivery and
archival, rather than a control-specific retention mechanism.

## Provider address

Optional `config.response_url` (runtime profiles: `execution.response_url`) is
passed unchanged to each Turn invocation. Turn owns URL validation, provider
HTTP/SSE and the default address when omitted. It is a complete Responses URL,
not a base URL or protocol selector, and is resolved on the Turn host. Run does
not detect simulators, rewrite URLs or retry against another endpoint. Credential
selection remains independent; the bearer credential is sent to the selected
address. See [runtime provider configuration](../setup/README.md#provider-address).

## Model-controlled reasoning

The model can call `set_reasoning_effort` to change the effort for later Turns
of its current Run. Run supplies this tool directly in ordinary, Wizard and
Witch Runs. It works even when no external tools, Host route or mailbox are
configured. Its one argument, `effort`, takes the same values as Turn settings.
The provider must support the requested level.

The runtime setting `execution.dynamic_reasoning` defaults to `true`. Direct
Run callers use `config.dynamic_reasoning`. Setting it to `false` removes the
tool and rejects a batch containing the reserved name before dispatch. Manual
`/reasoning` still works through the existing control interface.

The call can accompany other work in a batch. Each valid call returns a
`reasoning_requested` receipt. The last valid model choice is pending until
the next normal model invocation. An operator setting waiting at that boundary
takes precedence. Invalid arguments return a tool error and leave the pending
choice intact. An actual change is reported on `run.control.applied` when the
next request is prepared. The current request, Goal and future Runs keep their
own settings.

## Executable contract

Responses are bounded to 33554431 JSON bytes excluding LF.
Overflow reports `response_limit`, acknowledged counters and
`history_complete:false`, omitting texts, carry-forward and diagnostic evidence without claiming recovery
through that response. The limit still applies to a genuinely oversized answer,
explicitly requested carry-forward, or an explicitly requested diagnostic product;
there is no silent truncation or automatic fallback. Large unrequested evidence
does not change successful completion into a limit.

## Reference

### Install

Requires a Rust toolchain supporting edition 2024. Platform: Linux.
From this component directory:

```sh
cargo build --release --locked
cargo install --path . --locked
```

Build: `target/release/mrc-run`. Install: normally `$HOME/.cargo/bin/mrc-run`.
Keep the repository's protocol-only packages available for source builds.
Tests: `cargo test --locked`. Executable integration tests independently build
the selected sibling components into their debug targets before invoking them;
they do not select pre-existing release binaries.

### Commands

```sh
mrc-run describe --json
mrc-run invoke < private-prepared-input.json
```

`invoke` reads one bounded newline-terminated JSON object (16 MiB excluding LF),
starts without EOF, and writes an intended product when one is available. Empty or
incomplete EOF, oversized framing and invalid requests are rejected with exit 2
and a structured stderr error. No default invocation. `config.output_mode` defaults to `single`; explicit `stream`
forwards provisional answer and public reasoning-summary frames before the unchanged
terminal product. Updates carry run/turn identity and a run-wide sequence; they do
not establish completion, authorize tools, or enter conversation history. Streaming
updates have a separate 32 MiB aggregate bound. Exit 0 means
the required exchange and delivery settled, including handled provider outcomes,
Run budgets and confirmed cancellation. These reports remain application data in
both hosted and direct mode. Exit 1 means an operational failure, exit 2 input/CLI rejection, and
exit 3 means required delivery failed. Partial products may accompany nonzero
exits; they are not successful completion. Unconfirmed settlement is reported
with a failed or delivery-failed error and `settlement:"uncertain"`, not cancellation.

### Configuration

- Required envelope: `protocol:"mrc-component"`, `version:1`, `operation:"run"`,
  `input` and `config`. Unknown owned fields and duplicates are rejected.
- `input` contains required prior `history` and new prepared `items`.
- `config` requires `credentials`, `settings`, and explicit
  `turn_endpoint`/`execute_endpoint` (`command`, optional `args` defaulting to `[]`).
  For `mrc-turn`, select `args:["invoke"]`.
- Optional config: `include_evidence` (false; detailed diagnostic terminal payload),
  `return_context` (false; complete store-free carry-forward on success), `tool_binaries` (default `[]`), `artifact` (default null),
  optional `max_turns` (absent/null: unbounded; finite: positive), optional `max_tool_calls` (absent/null: unbounded; zero: no tools), `request_timeout_seconds` (0),
  `tool_timeout_seconds` (0). Zero or omission means no duration limit; positive values opt into a deadline. Run coordinates retention through Artifact; Execute owns only temporary capture and transfer.
- Optional common output_targets selects kinds/components at receiving endpoints.
  Run forwards the frozen list to explicit dependencies, which publish directly.
  result_delivery defaults to stdout for internal callers; Host uses targets for
  the outer action. Target mode prints no final product to stdout. Handled model/
  provider failures and budgets are selected application records, with exit 0 when
  required execution/recording/cleanup settled. Core failures remain nonzero.
  See [Wire](../wire/README.md) for framing and [Output](../output/README.md) for publication behavior.
- The optional `lifecycle` output surface emits `event: "settled"` with `status`,
  `error`, `uncertain`, and numeric `elapsed_ms`. The duration uses Run's monotonic
  clock from invocation entry through execution/recording settlement and required
  product delivery, sampled before publishing this event. It excludes upstream
  Submit/Context preparation and final optional publisher shutdown. It is a fact,
  not a UI-formatted duration or a guarantee that this best-effort event is delivered.
- Optional outer `request_id`: 1–256 UTF-8 bytes, echoed on operation responses
  and admission rejection when valid and unambiguous. Credentials stay transient.
- Validation and normalization precede observer connections and dependency calls.
  Missing required configuration fails; only declared defaults are applied.

### Credentials during a run

`config.credentials` selects exactly one mode:

```json
{"type":"auth","source":{"directory":"/absolute/auth-store","endpoint":{"command":"/absolute/mrc-auth","args":["invoke"]},"account_id":"selected-account"}}
```

```json
{"type":"snapshot","access_token":"TRANSIENT_TOKEN","expires_at":4102444800}
```

The Auth mode pins the account and endpoint and obtains credentials before each
model turn, including the first. There is no initial frontend preflight, account
switch or snapshot fallback. Auth owns expiry, refresh, locking and storage. The
snapshot mode supports direct callers without Auth and never calls an Auth source.
The old Run-level `credential_source` and untagged credential object are rejected.
Run passes the selected Auth source privately to Turn as `config.credential_source`.
After an eligible retry's full backoff, Turn rechecks local expiry before HTTP
dispatch. A still-valid snapshot is reused. An expired one is reacquired from
that exact source/account through Auth's public `credentials` operation; Auth,
not Turn, owns refresh. No model or tool work is replayed to refresh.
The body, pending attempt, retry eligibility, uncertainty and original deadline
are preserved. A provider 401/403 is not a refresh trigger. A fixed snapshot has
no renewal route and expires with `credentials_expired` before dispatch.
The source is interpreted on the Turn host, including any explicit SSH route;
those paths must be provisioned there. No endpoint translation or fallback occurs.
Credential products and raw Auth diagnostics are absent from history, State,
streamed text and Run result evidence. Acquisition has no independent duration
deadline; cancellation and bounded cleanup still apply.

### Store-free continuity

Explicit `config.return_context:true` requests a Run-owned `carry_forward` object
only after successful complete execution and selected recording settlement. It
contains `complete:true` and the readable conversation and tool history. Opaque native reasoning belongs to its originating live Run. The full Run product
retains its evidence; clients select socket fields through common output targets.
Submit consumes carry-forward on a
later store-free submission. Callers retain/pass it unchanged; they do not infer
continuation from text or failed results.


### Turn dependency outcome

Run invokes Turn with its newline-framed `mrc-component` request and consumes its
common response envelope. Turn exchange success requires exit 0 independently of
operation status. A valid exit-0 provider failure is a handled application outcome.
A nonzero Turn exchange is `turn_failed`; malformed replies and uncertain
settlement remain operational failures.
Malformed replies or nonzero exchange exits do not establish provider settlement.
In single mode the adapter requires exactly one newline-terminated response frame.
In stream mode it validates ordered Turn updates incrementally and retains only
the terminal product. Both enforce Turn's 16 MiB terminal JSON bound.

Local composition coverage in `tests/subprocess.rs` includes built Turn rejection
of expired credentials, invalid settings and invalid continuation, as well as
synthetic Turn outcomes and framing failures. The tests build their selected
dependencies from current source; no prebuilt release binaries are required. These checks are not live inference or installation
verification.

Opt-in live checks: `python3 tests/live_check.py --account <id> --model <model>`
builds the selected release executables first, then performs real authenticated
model requests and one shell-tool call. `--reasoning-effort` defaults to `low`.
The script retains its local artifact directory and reports only check summaries,
not raw credential-bearing exchanges.

Scoped recording requires `scope.expected_history_head` from Context preparation.
State atomically rejects pending/stale scopes before provider or tool effects.
Standalone recording has no expected history head. Wire `ExecutionConfig` is
shared with runtime definitions; credentials remain invocation-only.

### Tool result ownership

Tool operation outcomes are not Run outcomes. Run appends each collected tool
result to history and continues the model interaction without interpreting its
error, limit, cancellation, settlement or `result_complete` fields. The tool owns
those fields and the model decides what to do next. No automatic retry or
runtime-specific error wrapper is added. Endpoint invocation/protocol/delivery
failures and interaction-wide cancellation and budgets remain Run concerns.

### Optional live-instance mailbox

An opted-in runtime creates an exact Run binding in the independent Mailbox
component before launch. Host is one such runtime, not a requirement. Submit includes the
common-envelope `mailbox:{socket_path,invocation_id,session_id?}` in Run's request; the ID must
match its trace. No `MRC_STEERING_*` environment discovery remains. Run polls at
safe model boundaries, appends ordered user messages, records before acknowledgement
when recording is selected, and acknowledges consumption. Final responses drain
pending messages if budgets permit. Failure/cancellation closes admission and
leaves unapplied messages visible.

Standalone Run requests may omit the mailbox or use the same explicit socket/instance
binding supplied by another runtime. Run uses `mrc-mailbox` v5, not Host's protocol. It publishes its live contract at startup before recorder/model work; unready mailboxes reject submissions.
Run publishes its immutable component/interface/schema description before its first read. Run owns the command definitions; Mailbox validates only generic delivery and description bounds. Steering and reasoning commands promise no terminal command answer beyond their delivery/consumption facts.

The supplied mailbox socket must be reachable from Run's execution machine. For
SSH Run, Submit provisions a service-owned export before handoff and supplies its
remote-visible address. Run neither provisions SSH nor reinterprets a pathname
from another machine; its pull/acknowledgement protocol and boundaries are unchanged.

Execute supplies completed delivery objects and capability facts. Run pins one
ephemeral catalog per interaction and checks public completion/call association.
Run consumes bounded capture frames, invokes local Artifact allocation/append/index,
and attaches durable retrieval references after acknowledged capture. It never
opens Artifact's store directly or rewrites opaque tool result bodies. Artifact
allocations are per Execute invocation (including captured discovery); tools may
run remotely without sharing Artifact's filesystem. Selected tools must explicitly
include retrieval support; retention does not implicitly expose tools.

During bounded cancellation cleanup, already produced capture bytes may still be
persisted. A correlated completed call remains evidence even when its launcher
cannot settle; the Run still reports the interruption and does not start later
calls. Missing capture EOF or rejected storage does not establish full retention.

Runtime tools use one frozen config.runtime.gate_sockets map, copied from the
resolved execution profile into both Execute discovery and invocation requests.
Run retains target metadata in the catalog but removes it from model tool schemas.
It does not create gates, choose alternate routes, inspect Queue state or replay
ambiguous calls. SSH-backed Execute is an explicit endpoint with fixed launcher
arguments; local launcher exit cannot prove remote descendant cleanup.

### Completion contract deployment

Detailed fields formerly at the result root now live only in optional `result.evidence`.
Rebuild cooperating Run callers and readers with the shared Wire contract. No Goal or State database schema migration or user
preference change is required. State settlement and artifact storage formats are
unchanged. This is a deliberate contract change, not a compatibility fallback.

Runtime reasoning-effort updates use the same typed control mailbox as steering,
not synthetic conversation messages. Run retains submission settings separately
from its evolving effective settings. Immediately before each model invocation,
it takes the latest accepted effort in mailbox order; all other settings stay
unchanged. An in-flight Turn and its retries retain their original request.

Steering can require another invocation after a final response; settings alone
cannot. Run consumes settings-only final-boundary updates and atomically closes
an empty mailbox without manufacturing an invocation. Cancellation or limits do
not claim unused changes as applied. Changes arriving after the invocation's
control checkpoint wait for a later invocation, if one occurs.

After preparing, validating and serializing the next Turn request, Run emits
`data / run.control.applied` (`ControlApplied`) through the ordinary selected
targets. It identifies the submission, invocation and previous/new effort. It
means request preparation, not provider receipt or successful completion. No
change event is emitted for the same effective value or unused intermediate
selections. Mailbox consumption observation remains distinct from this application event.

`tests/reasoning_transport.rs` checks the Run → Turn → HTTP request path and
selected socket confirmations using source-built Run, Turn, Execute and Exec,
a synthetic provider, and the real standalone Mailbox service without Host. It covers repeated mid-request
changes, latest-value selection, preservation of other settings, and consumed
but unused final settings. Actual HTTP request bodies establish the transmitted
effort; mailbox acknowledgement alone does not. `tests/steering_transport.rs`
also checks prepared/live steering and application events across component
exchanges; CLI attachment tests check ordinary selected-event presentation.

## Model input during a Run

Each runtime profile can set these fields under `execution`. A prepared Run accepts them under `config`.

| Field | Default | What occupies the window |
|---|---:|---|
| `tool_interaction_window` | 128 | Completed call IDs, each with its arguments and result |
| `tool_call_bytes` | 65,536 | Bytes of complete provider-format calls including their arguments, newest first |
| `tool_result_bytes` | 98,304 | Bytes of complete provider-format tool result items, newest first |
| `assistant_message_window` | 32 | Turns containing assistant messages |
| `reasoning_summary_window` | 32 | Reasoning items containing a nonempty summary |
| `encrypted_reasoning_window` | 32 | Reasoning items carrying encrypted content |

When upgrading a saved profile, remove `tool_result_window`, `provider_continuation_window` and `provider_continuation_bytes`. These keys are rejected. Omitted fields use the defaults above. Choose a byte budget explicitly when replacing a custom result count.

The outer window counts one interaction per completed call ID. With 129 completed calls, the next request normally contains calls 2 through 129 and their matching results. Call 1, its arguments, its result and any references to them leave the request together. The original interaction remains in the Run. This window does not change how many tools the model can call.

Within that window, Run fills two independent byte budgets from newest to oldest. Each stops at the first whole item that would exceed its budget. The items keep their original order in the request.

- **Calls and arguments** share 64 KiB. An older call keeps its name and call ID in place. Its arguments contain a compact reference such as `{"arguments_omitted":true,"reference":{"turn":7}}`. Turn numbers start at 1 in the current Run.
- **Results** have 96 KiB. An older result carries the Artifact locator or an explicit missing-reference result when capture supplied no locator. A full result can accompany a compact call and vice versa.

Every fresh batch appears in full on its first presentation, even if it exceeds a byte budget or the interaction count. Later requests apply the normal limits. These rules apply to the current Run's model input. They leave the initial history, stored evidence and carry-forward intact.

The model can use `run_continuations` to list earlier Turns and recall up to eight Turns for the next request. For example, `{"action":"replay","start":7}` restores the original calls from Turn 7 in place, including any outside the interaction window. Their paired results follow the usual result budget. Only new calls execute. Run checks all requested ranges against the complete next frame before retaining a recall result. If the combined recall exceeds the frame limit, the model receives a correctable error and the saved result identifies the same error. A Run that ends before preparation records the selection as unprepared. Historical State and diagnostic evidence omit the encrypted payload.

Run reports the byte counts of full calls and references in `run.stats.tool_call_window`. The `tool_interaction_window` section reports the automatic count, limit and total completed interactions, with any fresh or recalled extras counted separately. In the Run body, `calls_bytes` and `arguments_bytes` divide the full calls. `call_references_bytes` counts the complete compact calls.

When Run Scratch is enabled, `run.stats.body.run_scratch.parts` reports
`working_notes` and `progress_and_prospect` in serialized bytes. Together
they equal the existing `run_scratch.bytes` total. Run measures the message
with working notes alone and attributes the extra bytes to Progress and
Prospect. A lone Progress and Prospect entry accounts for its entire message.
An empty pad reports two zeros. These measurements contain no note text.

### Multiple tool calls per response

Runtime profiles may set `execution.settings.parallel_tool_calls` (default `true`).
This permits the model to request several calls in one response; Run still executes
them sequentially in supplied order. Existing call-ID validation, whole-batch call
limits, failure handling and cancellation checks remain in force. Set `false` to
request at most one call per response. This is a submission setting, not a live control.

### Incremental Artifact receipts and recording failure

Run records Artifact metadata in State as ordered `source: "artifact"` evidence
with `data.format: "turn_artifact_delta_v1"`, rather than appending repeated full
metadata snapshots. `artifact_index` selects an allocation record within the Run
(`turn` and `turn_id` identify its model turn). A present `location` or `hints`
replaces that field; absent fields are unchanged. `calls` contains only new or
changed entries as `{index, value}` upserts within that allocation. Allocation
records and calls are not removed. Unchanged allocations and calls are not
re-recorded. This is Run's evidence projection; State stores it without interpreting
it. Existing historical snapshot evidence is left unchanged.

The checkpoint baseline advances only after State acknowledges the append.
After a definite append rejection, Run stops effects and attempts a separate,
empty append containing failure settlement against the last acknowledged counts.
It does not resend rejected conversation/evidence, erase missing-item counts, or
turn recording failure into success. A lost/invalid acknowledgement is uncertain:
Run does not guess counts or retry the write, and pending history remains available
for explicit guarded recovery. Failure settlement itself can also fail.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

The effective `settings.output_format` is published with `interaction.admitted`, retained in final `ResultData.output_format`, and stored in State execution metadata. This lets viewers render each interaction using Run's selected format rather than a viewer-session preference, including late subscriptions. It carries the existing Turn descriptor; it is not a new formatting interpreter in Host or Run.

## Tool results in model input

Run measures the compact reply and retrieval arguments against the byte window.
Execution evidence and the full Artifact protocol response retain the original
records. A truncated shell stream can have a separate `reference.retrieve_stdout`
or `reference.retrieve_stderr` receipt. These remain alongside
`reference.retrieve_response` while the older result is included by reference. Each locator
can be passed to `artifact_retrieve` or used in an `artifact_retrieve_many` batch.
