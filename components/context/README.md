# mrc-context

## What it is

An independently buildable Rust executable that prepares bounded model input
from explicitly selected sources. `build` returns usable prepared
instructions/history only when every required read, replay check and bound succeeds.

## What it consists of

A static discovery/CLI entry; one bounded newline request per process; authoritative
schemas and validation/normalization in `src/contract.rs`; owned source/core values;
public executable Policy/Understanding/State adapters; replay assembly and byte
budgeting; checked output, cancellation/owned-child cleanup; and separate optional
secret-safe observations. Its local package dependencies are transport-only Output and protocol-only
`../wire`, never a sibling implementation crate.

## What it produces

A completed `build` result has `instructions`, `history`, separate `sources`,
`budget` and `replay` metadata. Ordered pinned Policy revisions supply governing
instructions. Current scoped Understanding consolidation is labeled **revisable
historical understanding**, never policy. Replayable post-coverage State
conversation follows, then the current prompt exactly once, last. Historical
runtime/developer path hints and optional readable reasoning are excluded and
counted; required canonical provider data stays intact, with correlated results
and no extracted duplicate calls/messages.

Positive consolidation coverage must match a same-scope settled State ID/ordinal.
Only the owner's completed null current result means absence. History pagination
uses one fixed upper boundary throughout and reports completeness. Pending and non-completed interactions are excluded from model replay. Completed
interactions with incomplete or unmatched exchanges are also excluded atomically,
not partially replayed. Their IDs and reasons are returned in
`replay.excluded_interactions`; source outcomes and the actual history head remain
unchanged. State evidence is never rewritten, deleted or marked completed.
This lets the next prompt continue from usable history without inventing tool
results. Clients may display these exclusions. Ambiguous, unsupported or malformed
completed evidence, required source-read failures and bounds still fail plainly.

Budget usage measures compact serialized UTF-8 JSON of `{instructions,history}`,
including escaping, not tokens or a model context window. Aggregate source intake
and the full response have independent bounds. Metadata is not model content.
Callers must bound their complete Run request separately.

The secret-safe `context.stats` measurement separates prepared post-consolidation
history bytes/items from consolidation and the new prompt. Location metadata is
accounted for within instructions, not as a conversation message. It
includes source/excluded interaction counts and the fixed after/through State
ordinals. Consolidation measurements identify the included revision and its
covered-through ordinal (null when no consolidation was included). These are
facts about this successful preparation, not live retained-history totals or
token counts, and contain no consolidation or conversation text. CLI presents
them through `/stats history` and `/stats consolidation` without reconstructing
Context's selection logic or accessing State storage.

### Runtime instructions versus conversation input

Saved runtime profiles supply plain text through
`execution.settings.instructions`. Submit passes that text to Context's
`build.instructions`; Context assembles it first, followed by selected Policy
content in selection order, then `additional_instructions` under a multiline
`# Goal instructions` heading, then configured `paths` under `# Goal locations`.
Blank lines separate nonempty sections; empty sections are omitted. Paths are
serialized with their descriptions and working-directory markers, without reading
files or granting access. No generated `Locations:` conversation message is added. This is assembly order, not a separate authority
hierarchy. Submit forwards the assembled instructions in Run's settings, separate
from the prompt/history input lane. No instruction template or shell rewriting
is involved.

Tool-use preferences belong in that runtime instruction field, not in historical
understanding or appended prompt text. Scope them to the runtime's purpose and
available tools: for example, prefer dedicated Files/Code/Git tools where they
cover inspection, and Exec for real command execution or uncovered operations.
Changes to a saved profile apply to future submissions using that profile; they
do not alter an already prepared interaction. Editing runtime guidance requires
no Rust rebuild.

## Independent local build

Requires Rust/Cargo 1.99+, Linux (pipes, process groups, sockets and signals),
Context and the protocol-only package at `../wire`. No root workspace, build
script or sibling implementation is used. Registry dependencies are pinned in
Cargo.lock; offline builds require a populated Cargo cache.

From the repository root, with Cargo on PATH:

```sh
cargo build --locked --offline --manifest-path components/context/Cargo.toml
cargo test --locked --offline --manifest-path components/context/Cargo.toml
cargo clippy --locked --offline --manifest-path components/context/Cargo.toml --all-targets -- -D warnings
components/context/target/debug/mrc-context describe --json
```

Source builds require the relative Context/protocol layout.

## Machine operation and dependencies

`describe --json`, `--help` and `--version` have no operational setup. `invoke`
accepts one newline frame without waiting for EOF; `invoke --stream` is rejected.
Request and product bounds are each 16 MiB excluding LF. Stdout is product-only;
constructed errors/warnings use stderr. Exits are 0 success, 1 production failure,
2 rejection and 3 required delivery failure. Optional independently configured
output targets are bounded and best effort; the frozen target list passes to source adapters.

`build` requires explicit scope, prompt, ordered pinned policy refs, replay format,
byte budget and a State executable/store configuration. Policy and Understanding
sources are optional, explicitly selected additions; pinned policy references
require a Policy source. With neither selected, Context prepares State history
and the current prompt, returning the actual fixed history head (zero for an
empty scope). No additional stores are queried or initialized. Commands/arguments are
structural data passed directly, with no shell, mode insertion, probing or inferred
fallback. All owned input/config is validated before effects. Source replies are
validated as a new boundary, not accepted from exit status alone. Context issues
queries only.

SIGINT/SIGTERM cooperatively stop work. Owned executable groups use source/build
deadlines, shared streaming stderr observation without an aggregate cap, TERM up to 2 seconds then KILL/reap
up to 1 second. Unconfirmed required cleanup is failed uncertain settlement, not
cancellation. No unrelated process is signalled. Escaped/remote work, SIGKILL or
stalled OS primitives cannot be guaranteed settled. Stdout delivery is checked
with a five-second deadline; already settled work keeps its actual outcome.

Observation is separate, bounded to 100 ms/64 KiB, not inherited by dependencies
and off when omitted. It emits only settled status/code facts, never source
content/IDs, paths, request IDs, credentials or arbitrary stderr.

Excluding pending evidence does not settle its execution. State still rejects
new scoped recording while an interaction is pending; its runtime owner must
settle that interaction. Context never clears a possibly live execution.

### Duration limits

`source_timeout_seconds` and `build_timeout_seconds` default to `0` (unlimited),
including when omitted. Positive values impose explicit source and preparation
limits; cancellation and bounded process cleanup remain available in either mode.
Context performs only read-only preparation. Explicit synthesis/publication belongs
to [Consolidate](../consolidate/README.md), which gives publication a fresh source/build
allowance. Context rejects the old `consolidate` operation and Run configuration.

Clients do not impose a whole-consolidation duration limit.

### Goal location context

The optional `input.paths` is the caller-supplied locations obtained by Submit
through `goal_path_list`. Context includes nonempty indexes in the instructions
lane under `# Goal locations`, preserving declared paths (including SSH locations),
descriptions and working-directory markers. Empty indexes add no section.
The text participates in the existing serialized byte budget exactly once, as
instructions. `context.stats.instructions` includes `locations_utf8_bytes` and
the structured `locations` from that prepared input. No path lookup, SSH
connection, execution routing or ongoing synchronization occurs. Historical
conversation and the current prompt remain in the conversation lane unchanged.

### Interrupted remote dependencies

Context cleans up its owned local launcher on cancellation, deadline or exchange
failure. With SSH, successful local cleanup does not confirm that the remote
component stopped: Context reports failed/uncertain settlement, preserving the
original cause code. A cancellation before launch has no remote uncertainty; an
acknowledged completed dependency is not retroactively made uncertain by a late
cancellation. SSH transport loss is likewise uncertain. No retry or remote process
supervision is added.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

## Conversation windows

Submit selects the history policy for an ordinary scoped conversation in the runtime profile. The default is equivalent to this member inside `context`.

```json
"history": {"mode":"windowed","recent":16,"notes":128}
```

An interaction is one recorded exchange, including its user input and terminal answer. The recent window takes the last 16 ordinals after consolidation. The note window takes the preceding 128 in the same scope. A zero limit disables one window. The existing projection rules still govern pending and failed interactions. An old interaction without a note has an ID and outcome in the index. Full originals remain available from State.

Context pins the head once, reads the compact index from State, and pages the recent interval with State's explicit `history_read` projection `conversation_v1`. State filters tool/continuation bodies and intermediate assistant messages before transfer, omits execution settings, and substitutes count-only developer/reasoning markers. Context still owns terminal-answer interpretation and validation; State does not construct provider replay. The reported raw coverage describes precisely that interval. Both windows are measured as serialized Context item bytes. Run repeats the measurements for each provider invocation. These bytes already belong to the initial context. Tool-result window counts and median sizes describe tool output accumulated during the current Run.

Set `"history":{"mode":"full"}` to select all history rather than a bounded ordinal window. The independent replay choice governs transfer: conversational builds request the reduced view over that range, including only the last Run response text with unchanged validation metadata; `openai_responses_v1` execution replay requests originals. Context requires an exact transfer-projection match in both directions, even for empty pages, rather than silently accepting full rows for a compact request. Consolidate asks Context for the previous understanding and the original post-boundary conversation, with the history window omitted. Context reads State and validates the covered boundary through `interaction_inspect` for every build: only identity, scope, ordinal and settled status are needed, so already-covered bodies do not consume the source budget. The 16/128 history-window selection belongs to ordinary windowed submissions. Projections do not change retained data, pagination or pending/failed visibility.
