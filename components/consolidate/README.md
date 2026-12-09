# mrc-consolidate

An independently useful one-shot owner for explicitly requested synthesis and
Understanding publication. Build with
`cargo build --locked --manifest-path components/consolidate/Cargo.toml`; discover with
`mrc-consolidate describe --json`. No automatic/background consolidation exists.

`invoke` accepts one LF-framed `mrc-component/1` request, operation `consolidate`.
`input` supplies scope and Goal instructions. `config` explicitly selects Context and
its sources/policies, Run, tagged credentials, execution settings, optional cwd
and common output targets. Understanding is required for this operation; it is not
required for ordinary Run/Context work. The placeholder request used in contract
tests is [here](../../tests/components/consolidate/fixtures/request.json).

1. Ask Context for a captured read-only `conversation_v1` projection, including
   governing instructions, previous understanding and fixed history boundary.
2. Reject pending/incomplete or absent source history. Preserve captured scope,
   revision and coverage; never re-query a more convenient boundary.
3. Request one Run model turn with no tools, no Artifact, no recording, no control
   mailbox, and no carry-forward. The fixed synthesis instruction distinguishes
   user requirements, assistant claims, verified evidence and historical authority.
4. Require a completed one-turn/no-tool product and nonempty bounded replacement
   content, then publish once through Understanding with the captured guard.
5. Return the accepted Understanding record, Run identity and captured sources/budget.

Context source/build limits govern preparation. Provider waiting uses the selected
Run/Turn timeout, including zero/unlimited; it does not consume preparation or
publication time. Publication gets a fresh minimum of nonzero source/build limits.
Accepted source bytes, Run product bytes and publication bytes share the configured
source-byte allowance. No frontend timeout or synthesized budget is added.

Request bound: 20 MiB. Product bound: 32 MiB. One request per process; no stdout
partial product. Exit 0 confirms production and product delivery, 1 production
failure/cancellation/limit, 2 rejection, 3 required delivery failure. The process
emits its own structured records; dependency warnings are bounded safe summaries.
Required pipe delivery is bounded to five seconds, child cleanup to six seconds.
Context and Understanding receive the common selected output targets. For the
internal synthesis Run, Consolidate narrows those selections to public diagnostic
and measurement sources (`error`, `warning`, `diagnostic`, `run.stats`, `turn.stats`,
`provider.dispatch`, `provider.http`, `provider.retry`). It never broadens the
caller selection or changes routing, field projection, identities or correlation.
The synthesis's conversation input, generated text, result and lifecycle are not
public operation output. Each dependency still uses its required stdout product;
Consolidate preserves its outer result_delivery choice and publishes its own
result/records to matching targets. Reporting and durable Error collection are
independent of this optional Output selection.

A lost publication acknowledgement or failed output after publication is uncertain
from the caller's perspective. The owner never retries publication or another model
turn. A guarded conflict remains a conflict; the adapter conservatively preserves
publication uncertainty where acceptance is not confirmed. Understanding owns the
transaction and revision guard. Killing a child does not prove rollback.

`tests/publication.rs` uses real temporary State/Understanding/Policy/Context/Run
executables and a synthetic Turn. It is opt-in with explicit `MRC_CONTEXT_TEST_*`
paths and `cargo test --test publication -- --ignored`. No live credentials or
provider are required. The root verification report records the actual results.

## Progress diagnostics

Consolidate emits structured `data` surfaces `consolidation.synthesis` (captured revision,
history coverage and invocation/tool limits) and `consolidation.publication`
(expected revision, coverage and replacement UTF-8 bytes immediately before the
publication attempt). Neither event confirms publication. Only the validated
Consolidate product confirms the accepted revision and coverage.

Clients use ordinary progress, diagnostic, measurement and product rendering. They
do not suppress an internal synthesis conversation or interpret its settlement:
that exchange stays behind Consolidate's composition boundary. A publication
receipt is not a conversational answer; Host process settlement is separate from
both. Optional State-answer recovery requires a matching recorded conversation;
no match is normal absence, not an expected-answer failure. Missing optional
Output is unobserved delivery, not proof of publication
success/failure and not authorization to retry.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

## What to retain

Consolidation preserves the intent behind decisions, their rationale and unresolved questions needed to continue. It carries still-valid decisions across revisions and distinguishes a proposal from an accepted direction. Current implementation details belong in the source. Consolidate synthesizes from the previous understanding and original post-boundary conversation, including when ordinary submissions use interaction notes.
