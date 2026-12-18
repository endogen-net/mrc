# Scratch

A Run can keep working values and revise a conclusion as evidence changes. A Goal can keep a handoff for a later Run. A tool call writes each note explicitly.

| Scope | Model tools | Current view |
| --- | --- | --- |
| Run | `run_scratch_write`, `revise`, `retire`, `read`, `history` under the same prefix | The current title and body of every active entry, with its ID, revision, creation Turn and last edit Turn. |
| Run progress | `run_progress_update` | One optional entry in Run Scratch with current progress and prospect. |
| Goal | `goal_scratch_write`, `revise`, `retire`, `read`, `history`, `list`, `search` under the same prefix | An index of recent active titles and summaries. Read an entry by ID for its body. Search covers all current entries, including bodies outside the index. |

Run appends changes to these views so previously sent input stays in place. A later revision supersedes an earlier one. After provider compaction, Run includes the current views again.

Use `run_progress_update` when keeping your place helps. Record what you can rely on in `progress` and the route still worth anticipating in `prospect`. Either can be written first. For example, after a receiver test passes, an update might contain `{"progress":"Local delivery survives disconnect","prospect":"Check that a new remote receiver can attach"}`. As the route changes, update the relevant field. Omitting a field preserves it. An empty string clears it. Clearing both removes the entry from the current view. A later update in the same Run reuses its ID. Use `run_scratch_history` and `run_scratch_read` for earlier versions, or select `progress` or `prospect` as a Compare field. Each field accepts up to 16,384 UTF-8 bytes and counts toward the Run pad limit.

Each edit advances the entry revision and the pad revision. A revision receipt identifies both. To inspect the inputs behind an earlier conclusion, read the first revision of that conclusion, then use its `pad_revision` to read another Run entry or the entire Run pad. A `turn` selector returns the state after the last edit in that Turn. When several edits share a Turn, use the pad revision to select an exact point. Revise changes the supplied fields and preserves the others. Revise and retire take `expected_revision` so competing edits to a Goal note are visible to the caller. Retirement removes the note from the active view and preserves earlier revisions.

A Run holds up to 64 current entries and 64 KiB of combined title and body text. The Goal index includes the most recently changed 16 active entries, including their full titles and summaries. Read and search remain available beyond that limit. The Goal index is loaded on first use by Run and refreshed after this Run edits it. Explicit reads and searches see other Runs’ committed changes. Historical entries and tool results are retrieved on demand.

Run Scratch is a SQLite file at the configured execution location. Goal Scratch instead belongs to the environment owning the selected Goal: its automatic index, explicit operations and Compare operands all invoke the same `goal_scratch` Runtime Gate target. No tool falls back to an executor-local Goal database. The owner retains the existing `<goal-database>.goal-scratch.sqlite` pathname and revision history. Wizard and Witch bind their private owner target beside their private history database. First write initializes that store. Each revision references its title, summary and body by value ID, so editing one field stores its new text once. Run notes are keyed to the originating Run and each later Run starts with an empty Run pad.

Configure the owner Gate target with `mrc-goal-scratch invoke` and server-bound configuration `{"scratch":{"owner":true,"goal_database":"/absolute/owner/goal.db.goal-scratch.sqlite"}}`. Select that target alongside existing Gate targets in runtime execution access; the existing Gate provisioning supplies local or SSH-forwarded connectivity. Tool-side `goal_scratch_gate` holds only the adapter binary and reachable socket, while Submit supplies the selected Goal ID and Run supplies provenance. The transport-only `goal_scratch_invoke` operation carries those trusted bindings separately from model arguments; it is not a model tool. An explicitly configured target must refer to the selected Goal owner's environment; executable paths do not deploy the owner there.

Automatic Goal-index failure clears any previous projection, emits one correlated Run diagnostic and caches unavailability for the remainder of that Run. This differs from a successful empty index. Run notes continue to update independently, cancellation still stops the Run, and explicit Goal operations retain their actual failure. Optional Goal route provisioning does not veto ordinary prompt admission or create another store.

`compare` accepts a `left` and a `right` operand. Each can hold `text`, a `scratch` reference with pad, ID, optional revision and field, or `artifact` with ordinary Artifact retrieval arguments. It compares UTF-8 data, preserving line endings. On differences it reports the changed span on each side after removing the shared leading and trailing lines. Artifact results include the byte offset, bytes read and EOF for each range. A partial read can establish equality only over that range.

Malformed model arguments remain correctable tool data. Artifact dependency failures, cancellation, limits and uncertain settlement instead retain their native terminal outcome, nonzero process exit and available cause/dependency references. No comparison is emitted unless both reads succeed. Execute can deliver such a valid failure product as data: batch completion is not proof that the comparison completed.

Forwarded Goal owner terminal outcomes use the shared component exit contract: `failed`, `cancelled` and `limit` exit 1, `rejected` exits 2, and `delivery_failed` exits 3. The wrapper's report and failure product preserve the outcome and any uncertain settlement, with the owner report as a cause and the owner/helper observations as dependencies. This prevents a valid owner rejection or delivery failure from becoming an exit/report protocol mismatch at the caller.

The compiled-in default tools, Wizard and Witch expose Scratch and Compare alongside `inform`. Scratch tool calls use ordinary tool dispatch diagnostics. The CLI shows the current entry counts and serialized bytes for each selected Scratch section. Until compaction, the bytes include earlier updates still present in the request.

Reading one entry by ID or listing its revisions also returns the original
`call_id` alongside the Run and Turn. Use that ID with `state_interaction_calls`
in the corresponding interaction to find the call position and inspect nearby
work. The automatic Scratch views keep their existing size and selection rules.
