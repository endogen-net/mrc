# mrc-turn

## What it is

An independently installable tool for **one authenticated provider request** to OpenAI’s Responses endpoint. It receives prepared context, settings, tool definitions, and caller-supplied credentials.

## What it consists of

Request/credential validation, provider HTTP and stream handling, replay normalization, result contracts, and a one-shot stdin/stdout adapter.

## What it produces

A structured outcome preserving the complete terminal provider response alongside provider text, requested tool calls, replay/continuation data, or explicit failure/cancellation. The caller decides whether to execute calls or request another turn.

## Reference

Request validation,
normalization, discovery and newline-framed `invoke` are implemented. Responses
use the common envelope with structured errors and explicit uncertain settlement.
Serialized replies are bounded before writing; discovery advertises the response
schema and byte budget.

### Install

Requires a Rust toolchain supporting edition 2024. Platform: Linux-tested.
From this component directory:

```sh
cargo build --release --locked
cargo install --path . --locked
```

Build: `target/release/mrc-turn`. Install: normally `$HOME/.cargo/bin/mrc-turn`.
Keep the repository's protocol-only packages available for source builds.
Tests: `cargo test --locked`.

### Commands

```sh
mrc-turn describe --json
mrc-turn invoke < private-prepared-input.jsonl
```

`invoke` reads one bounded newline-terminated JSON request without waiting for EOF
and returns one JSON outcome. The request bound is 16,777,216 bytes excluding
the newline. Incomplete or oversized frames are session failures; complete
malformed frames receive a rejection. There is no default operational command.
`describe --json` lists request, configuration and response schemas and byte bounds
without provider access.

### Configuration

- Required envelope: `protocol:"mrc-component"`, `version:1`, `operation:"turn"`,
  `input`, and `config`; optional request_id, output_targets and result_delivery.
- `input`: required prepared `context`, optional `tools` (default `[]`).
- `config`: required `credentials` (`access_token`, `expires_at`) and `settings`;
  optional `request_timeout_seconds` (default `0`, range `0..=3600`). Zero means
  no duration limit; a nonzero deadline covers the entire Turn, including retries
  and backoff and optional credential acquisition, not just connection
  establishment or stream idle time.
- `config.compact_threshold` defaults to 100,000 provider input tokens, with
  a minimum of 1,000. Turn supplies this threshold in `context_management`
  on each Responses request. The provider performs automatic compaction
  during the same stream. A provider rejection follows the normal error path.
- Optional `config.credential_source` is an explicit Auth endpoint, absolute
  directory and fixed account ID, interpreted on the Turn host. It enables only
  pre-dispatch reacquisition of a locally expired credential. Auth still owns
  refresh and storage. Omission retains standalone fixed-snapshot behavior.
- `settings` requires explicit `model`, `reasoning_effort`, `reasoning_summary`,
  `reasoning_context`, and `instructions` (empty allowed). Summary choices are
  `none`, `concise`, `detailed`; context choices are `current_turn`, `all_turns`.
  Optional `reasoning_mode` (`standard` or `pro`), `text_verbosity`, `tool_choice`,
  and `max_output_tokens` are omitted from the provider request when absent.
  No defaults or null values. `tool_choice` also accepts a specific function
  (`{"function":"read_file"}`) or allowed subset
  (`{"allowed":{"mode":"auto","tools":["read_file","grep"]}}`).
  Named choices must reference supplied tools. See the aligned contract for details.
- Fixed provider policy: `store:false`, `stream:true`.
- `settings.parallel_tool_calls` defaults to `true`, allowing multiple tool calls in one provider response. Set it to `false` to request at most one. This controls model output, not execution concurrency; Run executes calls sequentially in returned order.
- Prepared context can include
  continuation and tool results. Turn never executes tools or restarts prior work.
- Optional common output_targets selects receiving endpoints. No operational CLI
  flags or ambient transport selection. All owned input is validated before
  publication/provider effects. Keep credential-bearing input private and
  uncommitted. Discovery and validation derive from `src/input.rs` and its
  component-owned rules in `src/definitions.rs`, not from this documentation.

### Response and exits

Stdout carries one product envelope with `result.result_complete` and, when
available, `result.turn:{text,calls,continuation,usage?}`. Failures are structured
`mrc-message/2` reports on stderr, not stdout error/status/warning envelopes.
Accepted failures may also return an explicitly incomplete evidence product.
In-flight interruption without a known provider outcome is failed/uncertain,
not confirmed cancellation. An available completed provider result survives late
cancellation.

The product bound is 16,777,216 serialized bytes excluding newline. Oversized
known completed output produces an incomplete product with
`result.turn:{provider_completed:true}` and a `response_limit` error record;
text and continuation are not silently truncated or claimed recoverable.

Exit 0 means the provider exchange and required delivery completed, including
provider refusals/failures such as quota exhaustion. Such outcomes retain their
native evidence and truthful result completeness. Each failed attempt emits a nonterminal report on required stderr; selected
Output targets receive a bounded projection and reference. A handled failure
does not make the enclosing required exchange fail.
Operational failures return 1, input/CLI rejection 2, required delivery failure 3.
Malformed transport, local bounds and uncertain cleanup remain operational failures.
One newline-terminated request is processed; `invoke --stream` is rejected.
Required internal products use stdout; result_delivery targets suppresses outer
stdout. Optional receiver loss never changes the required outcome.

### Provider surfaces

Common output targets select kind `data` and surfaces `provider.http`,
`provider.event`, `provider.response`, `provider.error` (report ID and code) or `provider.retry`.
Whole source values or arbitrary RFC 6901 pointers are available. Native unknown
fields, nested usage values and event types pass through. Missing selections are
silent. The former `config.observations` whitelist is removed and rejected.
See the [Wire output contract](../wire/src/output.rs) for the frame and selection types. A text target activates provisional text
without requiring streaming stdout.

The required response also retains the full terminal `provider_response`.
Execution normalization and continuation remain separate; completed output-item
events may supply continuation when the terminal snapshot has an empty output.
Existing bounds and transient-credential protection still apply. Oversized required
products report an explicit limit; optional frame delivery may be lost.

### Automatic compaction

Turn preserves each native `compaction` item and any following
`configuration_update` in the ordered continuation for the live Run.
The live continuation carries the encrypted content needed for the next
request. Readable provider observations and retained history omit that payload.
A tool call before a checkpoint in the same response would lose its matching
result when Run trims the prefix. Turn rejects such a response before dispatch.

During a Run, an effort change is appended as a `configuration_update` in
`input`. The top-level effort stays fixed. Dispatch diagnostics show the
effective effort. When present, `turn.stats.compaction` reports the number
and serialized bytes of returned checkpoints, and `turn.stats.reasoning_removed`
counts provider-reported reasoning removals by reason.

### Public reasoning summaries

Turn reconciles public summary deltas with `reasoning_summary_text.done`,
`reasoning_summary_part.done`, completed reasoning items, and the completed
response, by output-item and summary-part index. Only an unseen suffix becomes
an ordinary `reasoning_summary` text update; repeated snapshots do not replay
text. Conflicting text is rejected rather than guessed or rewritten. Run and
clients need no provider-specific recovery logic.

Summary `none` suppresses these updates. Private reasoning text and encrypted
content are never substituted, and missing bodies are never generated. Summaries
remain provisional text, not conversational answers or completion evidence.

Comparison precedes credential redaction so split deltas and whole snapshots
agree; every resulting update passes through the existing text redactor. The
transient comparison buffers are zeroized on release and capped at 16 MiB of
original summary text across parts, separate from serialized update accounting.
Required text fails explicitly at this bound; optional socket text may stop
without failing required provider work, as with its existing encoder budget.

### Stream and result bounds

The 16 MiB incoming bound applies to each unfinished SSE event, including its
framing/comments, and resets at the event delimiter. It is not a lifetime traffic
or token budget. Limit reports identify the boundary, observed bytes, and limit.
Raw event bodies remain live observations; they are not accumulated into a second
copy of the final product. Authoritative completed items, continuation, terminal
response, and original failing events retain their existing owners.
Turn and Run count JSON-encoded text bytes for update budgets, excluding repeated
frame envelopes. Final products retain their separate serialized size limits.
An incomplete stream never authorizes tools or a completed answer.

### Provider errors

MRC classification is in the selected error record's `code`; operational failures
also use required stderr. When available, `provider_error`
retains the complete provider `error` stream event, or an HTTP error object with
`http_status`, `body`, `body_truncated`, and `body_read_failed`. HTTP error bodies
are buffered to at most 65,536 bytes. A complete valid JSON body is retained as
a readable projection after removing provider-private replay fields and applying
credential/known-replay redaction. Non-JSON, oversized or incompletely read bodies
retain only their observed byte extent and SHA-256, with
`representation: "extent_and_sha256_only"`; no raw prefix is archived. Truncation
or an interrupted body read is explicit, not represented as a complete payload.
Terminal failed/incomplete response objects remain in `provider_response`.
These existing functional fields remain in the result. First-hand failure evidence
is also reported at its origin on stderr. HTTP `response_body` attachments use
`serialized_facts` containing the same safe projection or bounded-evidence
description, never unexamined transport chunks. The extent and fingerprint cover
all observed bytes, including bytes beyond the buffer; read failures label partial
source coverage. Structural replay omission happens before attachment publication,
so fresh ciphertext split across HTTP chunks cannot bypass outgoing-secret
redaction. HTTP classification, retry decisions and correlation are unchanged.

The supplied input field is `context`; the obsolete `history` field is rejected.
`reasoning_effort` accepts `max` and forwards it unchanged, subject to provider
model support. Turn exposes no model-catalog operation.

### Causal troubleshooting evidence

Failure reports retain safe request/implementation identity, the first decisive
stream event, parser state and the actual recovery decision. Unknown progress,
insufficient lifecycle evidence and observed output are distinguished rather than
collapsed into one marker. Linked recovery observations distinguish a scheduled
retry from entry into its next local dispatch and a completed retried exchange.
Malformed/unfinished units and conflicting representations retain the evidence
needed to inspect the specific check, with explicit credential redaction and
existing large-facts attachments. This is not a full prompt or stream archive.
Turn counts recognized moderation metadata in the attempt evidence without
issuing a warning. Unfamiliar or invalid event shapes still generate a
nonterminal observation (`provider_event_unrecognized`) through the Reporting/Error
path, even when the stream later succeeds.
Reports retain the credential-redacted event, local event ordinal, attempt and
request correlation, classification and replay-safety effect. Subsequent attempt
failure, interruption and recovery reports link the event observation; no Error
endpoint or second logging framework is introduced inside Turn. Archive retention
still depends on the configured observer, not on a live Output viewer.
The [error architecture](../../docs/error-architecture.md#coverage-and-causes) explains how source coverage, observer delivery and retained evidence relate.

### Conservative overload retry

Turn accepts the defined flat error event and nested `error:{code,message,headers}`
event. A retry-eligible attempt may have known `response.created` or
`response.in_progress` lifecycle events with empty output snapshots, and validated
non-consequential `response.metadata`, before that error. The metadata allowance
is deliberately structural: only `type`, a nonnegative integer `sequence_number`,
a nonempty `response_id` and `metadata` are allowed at the envelope level.
`metadata` must contain only `openai_chatgpt_moderation_metadata`, a nonempty
object whose members are object-valued `generation`, `prompt`, `tool_call` or
`tool_response` moderation fields. Extra/unknown fields or malformed values do
not gain replay permission merely by using the familiar event name.

Validated metadata is reported but does not introduce or clear a replay barrier.
This separates diagnostic coverage from control flow: the invocation-30 overload
exposed a compatibility gap, not a reason to ignore all unknown provider events.
Policy evidence identifies this classification as `responses_retry_v2`.
Reasoning, text, tool calls, unknown progress, output-bearing snapshots,
conflicting error fields, partial output, ambiguous EOF and transport interruption
never authorize this focused retry. The frozen model request is reused; Run and
tools are never replayed.

Only the established transient overload/rate-limit codes qualify. The existing
bounded local backoff remains; there is no retry-count ceiling. Valid Retry-After
guidance is honored without a per-wait ceiling, plus bounded jitter; Turn never
shortens provider guidance to retry early. Waiting remains cancellable,
and an explicitly configured request deadline still applies. There is no separate
response-start or stream-idle deadline in Turn. A nested `NO_MORE_RETRY` marker
is a conservative local veto, reported as `provider_retry_withheld`; it is not
proof of quota exhaustion or evidence that an outer HTTP header was present.
Unknown/conflicting guidance cannot grant retry. Native provider causes and the
governing retry decision are retained through the common reporting stream.
The HTTP failure header is reported as soon as the error is known; its safe body
attachment is published only after bounded projection or extent/digest preparation.
Before waiting, `provider.retry` data and a diagnostic observation carry the
scheduled delay, optional provider-requested delay (seconds), retry number,
failure category and originating error-report ID. The CLI presents the wait as a
theme-controlled warning marker, for example
`<provider retry: waiting 5m 10s · attempt 1 · provider_stream_error>`, using the
same entry renderer as `<finished: …>` (yellow by default). This is a scheduled
wait, not a countdown or a declaration that the whole interaction failed.

Cancellation or an explicit deadline during a wait after a known rejection ends
as a known cancellation/limit, not uncertain provider execution. An in-flight
request or incomplete response read remains uncertain. Earlier attempt uncertainty
is preserved even during backoff; waiting alone never establishes settlement.
Interruption diagnostics identify `provider_phase` as `before_dispatch`,
`in_flight` or `retry_wait` and retain the related attempt report.

A structurally completed response with no text and no calls is valid. Deltas alone
never establish completion. Completed output items still survive an empty terminal
snapshot; provisional text is not fabricated into a final answer.

Request byte accounting uses optional `input.origin` (`initial_entries`,
`invocation`) supplied by Run. This is measurement/correlation information only
and is never forwarded to the provider. `provider.dispatch` and request statistics
include the invocation and final-format body parts when origin is supplied.
Initial instructions and initial provider items, subsequent items plus the tool
catalog, and remaining settings/framing form disjoint byte contributions.
`request_bytes` remains the independently measured serialized body size, excluding
HTTP headers and network overhead. No inference behavior is changed by accounting.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
