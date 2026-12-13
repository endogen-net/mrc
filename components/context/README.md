# mrc-context

## What it is

An independently buildable Rust executable that prepares bounded model input
from explicitly selected sources. `build` returns usable prepared
instructions/history only when every required read, replay check and bound succeeds.

## What it consists of

A static discovery/CLI entry; one bounded newline request per process; authoritative
schemas and validation/normalization in `src/contract.rs`; owned source/core values;
public executable Policy/State adapters; replay assembly and byte
budgeting; checked output, cancellation/owned-child cleanup; and separate optional
secret-safe observations. Its local package dependencies are transport-only Output and protocol-only
`../wire`, never a sibling implementation crate.

## What it produces

A completed `build` result has `instructions`, `input`, separate `sources`,
`budget` and `replay` metadata. Ordered pinned Policy revisions supply governing
instructions. State supplies the selected conversation in chronological order.
The current prompt appears once at the end. The State head stays fixed while
Context pages through the selection.

Conversation history includes the original task, recorded steering and the
confirmed final answer. Context removes a reserved top-level `history_note`
only when State records the matching note separately. A failed or cancelled
interaction carries an outcome marker. Pending interactions and unsupported
records are reported in `replay.excluded_interactions`. Explicit execution replay
uses the original exchanges and requires matching calls and results.

Budget usage measures compact serialized UTF-8 JSON of `{instructions,input}`,
including escaping, not tokens or a model context window. Aggregate source intake
and the full response have independent bounds. Metadata is not model content.
Callers must bound their complete Run request separately.

The `context.stats` measurement reports instruction, history and prompt sizes,
source and excluded counts, and the State ordinal range. It contains no
conversation text. The CLI shows the prepared snapshot through `/stats`
and `/stats history`.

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

Put runtime tool preferences in the instruction field. Scope them to the runtime's purpose and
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
byte budget and a State executable/store configuration. Pinned policy references
require a Policy source. Without a policy selection, Context prepares State history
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
Context reads the configured sources without modifying them.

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
"history": {"mode":"windowed","recent":16,"notes":64}
```

The default history includes the most recent 16 interactions and an index for
the preceding 64 in this scope. Each interaction occupies one ordinal. A zero
limit disables that window. Older records without notes still have an ID and
outcome. Earlier material remains available through the selected State reader.

For each recent interaction with prompts, Context includes a short historical
label with the interaction ID, ordinal, time and outcome. When available, Run
also supplies the Turn count, completed call count, working directory, distinct
paths with applied Files receipts and failure or uncertainty details. A steering
prompt can carry a separate label showing how many calls had completed when Run
incorporated it. Older records can lack these fields.

The CLI's `Interaction facts` line measures those labels within `Recent interactions`.
The subtotal includes the labels once. They leave the request with their interaction.
Older notes, instructions and explicit execution replay keep their existing formats.

Context pins the head once, reads the compact index from State, and pages the recent interval with State's explicit `history_read` projection `conversation_v1`. State filters tool/continuation bodies and intermediate assistant messages before transfer, omits execution settings, and substitutes count-only developer/reasoning markers. Context still owns terminal-answer interpretation and validation; State does not construct provider replay. The reported raw coverage describes precisely that interval. Context reports the serialized provider-item bytes for both history windows. These bytes already belong to the initial context. Tool-result window counts and median sizes describe tool output accumulated during the current Run.

Set `"history":{"mode":"full"}` for all history within the configured bounds.
Conversation replay requests the reduced projection. Explicit execution replay
requests originals. Context checks the returned projection even on empty pages.
