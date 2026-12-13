# mrc-cli

With shared installation bindings and a selected last or default Goal, run `mrc-cli` without arguments. Explicit CLI options take precedence. Tool exposure follows the selected Goal's runtime.

| Command | Effect |
| --- | --- |
| `/status` | Show the selected Host session and current activities. |
| `/cancel` | Request cancellation of the unique current Host activity. |
| `/quota [account]`, `/account [account]` | Show usage or identity through Auth and its account-data selection. |
| `/queue`, `/q list` | Show the selected managed collection and drain status. |
| `/q add TEXT`, `/q edit NUMBER TEXT` | Prepare a new package or replace a pending prompt through Submit. |
| `/q delete NUMBER`, `/q restore NUMBER` | Soft-delete or restore an eligible item. |
| `/q start`, `/q stop`, `/q auto on`, `/q auto off` | Control Host admission and automatic continuation. |

CLI is a transcript client and an owner of UI state. Submit prepares work, Host
orders/adopts it, Run executes it, and State owns retained conversation records.
CLI invokes their public interfaces and does not query their databases directly.

## Transcript theme

`--theme tokyo-nights` (the default) selects the restored original Tokyo Nights palette with muted runtime facts and amber paths. `--theme tokyo-nights-bright` selects the newer brighter palette with cyan paths and orange values. `--theme cherry-blossom` selects the independent Cherry Blossom palette with plum-backed headings, warm body text and leaf-green code. `--theme silver-ash` selects Witch’s neutral palette with a turquoise received-user-message accent: ordinary text, code and metadata use the terminal background; completed headings, warning labels and completion selections use black on white, while hard errors use the shared red. `--theme witch-hazel` selects the original charcoal, yellow and sage palette. All five ship embedded in the CLI. Personal `theme.yaml` rules apply over the selected base and `formatting.yaml` controls layout. Wizard passes the Cherry Blossom choice at launch.

Editable input and the immediate local submission echo retain their typing colour. Later `[user]` transcript entries use a clearly distinct foreground for both label and full literal text: sky blue in Tokyo Nights/Witch Hazel, turquoise in Silver Ash, and periwinkle in Cherry Blossom. The label is bold and the body regular; no background blocks are added. This is presentation only, not a stronger receipt/processing guarantee. [Theme settings](../presentation-config/README.md#draft-versus-received-user-messages) distinguish `purpose: input` from `purpose: message`; personal overrides remain authoritative.

## Selecting an instance

Run `mrc-cli init-config` to create the ordinary entry. On a new entry, `--auth-directory DIR` selects an existing Auth store and `--enable-error-retention` binds CLI reporting to the entry's Error socket. Explicit choices must match an existing entry. Witch uses these options before calling [Setup](../setup/README.md#fresh-local-ordinary-setup). Select another instance with `mrc-cli --environment-config /absolute/path/to/config.yaml`. The selected file must exist and name absolute config, data and state directories. See [instance paths](../../docs/instance-paths.md).

CLI preferences may follow the `paths` and `resources` mappings in the same file, or reside in the selected `paths.cli_preferences` file. Prompt history uses the concrete environment resource `resources.cli.prompt_history_dir`. Preferences may repeat that path only when they agree. Legacy `prompt_history_path` is accepted only when its `.goals` directory agrees with the environment; there is no derived state-root fallback. The obsolete `exec_stats_path` preference and resource are ignored; existing statistics databases are not opened, migrated or deleted. After entry selection, emergency journaling uses the parent of the prompt-history directory rather than the retired statistics path.

### Environment navigation

Goal and environment menus use the included [`mrc-bubblepicker`](../bubblepicker/README.md)
terminal executable. The ordinary Make build/install and Witch bundle supply it.
CLI uses its existing component resolver (`MRC_COMPONENT_BIN_DIRECTORY` when
explicitly set, otherwise `PATH`); it does not fall back to legacy `bubblepicker`.
The picker retains its existing `bubblepicker/history.json` XDG state location
so prior shortcut history remains usable without migration.

F6 or `/env` opens the existing picker over the named environment registry.
`/env NAME` replaces this attachment directly with the selected registered launcher.
The picker lists all registered environments, including the current one. Selecting it keeps the current attachment. Cancel leaves the current
client untouched. A permanent switch does not create a return attachment; exiting
the destination returns to its caller (normally the shell).

Ctrl-W and `/wizard` request a temporary visit through `/cli spawn wizard`.
`/cli spawn NAME` supports any registered launcher. `/wizard global` and
`/wizard NAME_OR_ID` retain the specific source-reference behavior. A visit
exits the source CLI completely, including its output viewer, before starting
its destination. A sibling `mrc-switch` executable waits for that destination
and then execs a fresh client attached to the exact original entry and Goal ID.
The helper has no service bindings or transcript and does not run either
runtime. There is one return attachment, not a navigation stack. A visit may
not initiate another visit. If a destination fails to launch, the helper
attempts to reopen the source. A direct switch that cannot exec its launcher
also attempts this fallback. If a permanent destination starts but fails later,
it exits to its caller rather than inventing a return.

Unattended model work stays with Host. On return a fresh client discovers its
current activity normally. When the departing client knew an unanswered run
trace, it can recover that exact recorded answer from the most recent 32 State
records (including the head), not arbitrary output generated during the absence.
Without matching State data, it reports that recovery is unavailable.

Last Goal retention is enabled by default. Fresh entries name a private `resources.cli.last_goal_path`. An older entry that omits the field uses `$XDG_STATE_HOME/mrc-cli/environments/<digest>/last-goal.json`, keyed by the SHA-256 of its canonical entry pathname. An explicit path still takes precedence. The small CLI-owned record
stores the selected stable Goal ID and optionally the unanswered activity ID.
Explicit Goal selection or a return attachment takes precedence over the saved
selection; a missing/inactive remembered Goal falls back to the configured
Goal default. The record is updated atomically on attachment, selection and detach.
It never changes the Goal component's default. This is navigation state, not
transcript or runtime state.

An environment can set `environment_switching: false` in its selected CLI
preferences. This disables switching/visit commands, related keybindings and
canonical owner operations in that client. A launcher can also pass
`--no-environment-switching`. Witch uses this flag. Fresh Wizard entries support switching. Existing Wizard entries retain their working environment preference. Ordinary map customization remains available: e.g.
`all_modes: {f6: null}` disables that key alone; `/env: null` in commands.yaml
disables that spelling alone. Ctrl-E retains end-of-line editing.

## UI commands

Default command bindings live in `src/aliases.rs`; built-in keybindings and vocabulary live in `src/config.rs` and `src/completion.rs`. Shorthands with argument grammars use `src/ui_commands.rs`. They translate UI
syntax and the selected context into canonical requests, then use the same
invocation and owner handlers as the full structured interface:

```text
/goal [NAME|ID|-]
/goals
/reasoning high
/future-reasoning [EFFORT|reset]
/steer Preserve this spacing
/pause
/resume
/inspect [general|runs|run ORDINAL tool [result] SELECTOR|tool [result] SELECTOR]
/scratch [run|goal]
/cmd list|show NAME|run NAME
/env [NAME]
/wizard [global|NAME|ID]
/last
/stats [context|history|run|turn]
/detach
```

`/goal` opens the picker; `-` returns to the previous Goal. `/goals` reads the first
100 active Goals; use the canonical operation for further pages. `/reasoning` and
`/steer` address the current exact Run; they never switch to a future setting or
another Run if no target exists. `/future-reasoning` without an argument inspects
the UI's future overrides. `/stats` defaults to the retained context measurement.
`/wizard` and `/last` use the selected Goal by default. An explicit
Wizard Goal or `global` is also accepted. `F6` and `/env` select an environment.

`/pause` and `/resume` address the exact attached Run through its existing live
control interface. Pause parks before the next model invocation or individual
tool execution, not during an in-flight operation; a final answer may settle
without parking. A paused Run still accepts controls and Host cancellation.
Receipt acceptance is not evidence that the Run has parked; use the paused
notice or `/status` to observe its applied phase. Resume continues that invocation
without replaying earlier calls. Steering received within a tool batch is applied
at the next model boundary.

`/scratch run` shows the current Run's complete active notes, including Progress
and Prospect. It works during a tool call and while paused. `/scratch goal`
lists the selected Goal's current note titles and summaries, including while
idle. Type `/scratch` to see both. These queries are read-only.

`/inspect` reads the selected Goal's recording State and, when available, the
exact Run's live position. `/inspect runs` lists up to the latest 100 history
ordinals; `/inspect run 7 tool result 2` reads a particular recorded result.
`/inspect tool previous`, `/inspect tool next` and `/inspect tool result next`
use the observed dispatch boundary. Selectors also accept `+3` (first three known
calls), `-3` (last three dispatched), `11-14` and `11,12,14`. Call views include a
100-character result preview; result views retain the full recorded delivery and
artifact references. A pending or unrecorded result is not fabricated. Keeping
the live cursor separate from State evidence avoids copying raw tool arguments
into Host control metadata. The structured `cli.inspect` operation also serves
an explicitly addressed, attached CLI.

The following queries use the same recorded-call selection as
[`state_interaction_calls`](../tools/state/README.md).

```text
/inspect calls from 87 through 95
/inspect calls tool exec contains cargo check
/inspect run 7 arguments from 92 through 92
/inspect run 7 result from 92 through 92
/inspect changes
/inspect coverage path /project/src/main.rs
```

Use `run N` for an earlier Goal ordinal. Otherwise the CLI follows the active
trace, or the latest recorded interaction while idle. Filters keep original
call numbers. Place `contains TEXT` or `path PATH` last. Continue a page with
the printed `from N prefix N` values and the same selection. The prefix fixes
the recording at the first page even while new calls arrive. For later work
start a new selection. Changes cover effects reported by the selected tools.
Coverage separates file versions and gives direct-read ranges for this page.

For `git_apply`, the dispatch line and `/inspect calls` show the requested
mode (`check` or `apply`) and patch path. Use the recorded result to verify
the outcome. Only an apply report can supply Git statistics to `/inspect changes`.

`/cmd list`, `/cmd show NAME` and `/cmd run NAME` use the selected Goal's stored
shell commands. Typed execution and optional Goal keybindings use the same
Execute path, selected tool profiles and Goal working directory; this is not a
second local shell runner. Commands execute on the configured executor, and a
nested SSH topology requires an independent usable client route. Exit status
and bounded stdout/stderr are presented. A chord such as Ctrl+1 requires a
terminal capable of reporting it distinctly.

A Goal command may instead store `"key":"esc+1"`: press **Esc**, release it,
then press **1** in command mode. The `esc+` prefix selects a command-mode
binding; it is not an Alt chord or a simultaneous modifier. The suffix uses
the existing key syntax (for example `esc+1` or `esc+f7`). Plain `1` still types
into the prompt. After an Esc-mode Goal shortcut is selected, the CLI immediately
returns to prompt mode, preserving the draft and cursor, before attempting
dispatch. A missing assignment, busy command or launch failure therefore cannot
leave the user in command mode. Output and exit status use the usual transcript.
The CLI immediately prints a “Starting Goal command…” acknowledgement before
refreshing the Goal or preparing the runtime, including for bound keys. This is
UI feedback that launch preparation has started, not proof that the shell has
launched or succeeded; preparation failures and the final result still follow.
Existing Ctrl/Alt/function-key bindings remain available with unchanged behavior.

This reuses the existing command mode and Goal-command execution path rather
than introducing escape-sequence timing or a second runner. It provides an
alternative to Ctrl+digits without requiring enhanced keyboard-protocol support.
Goal Esc bindings take precedence over personal/default keys in command mode
only; clearing or switching the Goal clears both kinds of Goal bindings.

Goal shortcuts carry their chord, not a cached command name, into dispatch.
The CLI resolves the current assignment and command body from one fresh Goal
read, so an external key swap cannot launch the former assignment. A removed
or ambiguous binding is rejected. Typed `/cmd run NAME` still selects by name.
Binding discovery refreshes at Goal selection, interaction completion and
`/cmd list`; there is no background polling. Use the revision-guarded
`goal_command_set` and `goal_command_remove` tools for individual edits, or
`goal_commands_set` for an atomic key swap. Saving never executes a command.

`/last` reads the highest recorded interaction ordinal in the selected Goal's
State scope and presents its terminal answer with the normal answer renderer and
the format saved on that interaction, not the viewer's current schema. It does
not search backward for an older successful answer. Pending, failed, cancelled,
empty and unavailable history are reported explicitly. Other active Host work
does not block the lookup. Unrecorded output is not recoverable through State.
The canonical `last_answer` operation retains a structured result, including the
recorded `output_format` for an answer (`null` on older records without metadata).

`/help` lists effective commands and descriptions in a two-column table. Each cell
wraps independently and is top-aligned; width is measured in display cells from the
current terminal on each request (80 columns for redirected output). Extremely
narrow terminals use a vertical list instead. Descriptions follow the effective
bindings, including renamed shortcuts, rather than assuming the defaults.
`/help reasoning` or `/reasoning --help` explains
one. Help and completion use the definitions even when runtime support is absent.
Personal slash commands are configured in `commands.yaml` alongside CLI preferences. Each binding produces one owner operation or invokes an existing built-in shorthand.
The CLI assumes its standard components; owners report unsupported operations and
invalid values through the ordinary invocation path.

## Personal commands and keys

For each of `commands.yaml` and `keybindings.yaml`, the CLI resolves three layers: compiled defaults in `cli/data/`, global maps beside the selected environment registry, then local maps beside `paths.cli_preferences` (or in `paths.config` for inline preferences). A map file reached through both scopes is applied once. All present files are validated, including lower layers replaced later; malformed or unreadable files identify their path and stop startup.

Each file may set `mode: merge` (the default) or `mode: replace`. Merge preserves lower bindings except explicitly overridden names; replace discards all lower bindings, including defaults. `{}` merges no changes; `mode: replace` alone produces an empty map. YAML `null` disables one name. Higher-layer `all_modes` keys override lower-layer mode-specific keys; within one layer the selected mode takes precedence over `all_modes`. Normalized key collisions within a mode are rejected.

Dispatch, help and completion use this effective command map: removed defaults cannot bypass it through the built-in shorthand parser. `/cli`, `/bin`, `/live` and `/help` remain reserved canonical access paths. Replacement changes UI spellings, not owner capabilities or authorization. Keeping map resolution separate from the shorthand grammar preserves that ownership boundary.

Startup and keybindings inspection reconcile the effective keys with those aliases.
Unknown shortcut names, unknown CLI-owned operations and misspelled simple edit
actions fail validation; a known disabled alias unbinds its shortcut. Remote owner
operation names remain governed by owner descriptions, not a client catalogue.

```yaml
# commands.yaml
/zip:
  call: /cli submit_prompt
  input:
    text: "Produce a zip of the sources and put it in /tmp/."
/focus:
  call: /live run steering
  input: {text: {from: arguments}}
/stop-run:
  call: /bin host activity_cancel
  input: {invocation_id: {from: active_invocation}}
```

```yaml
# keybindings.yaml
all_modes:
  ctrl+z: /zip
  f6: /cli spawn bunny
command:
  k: /cli history_previous
insert:
  f7: /bin goal goal_list {"limit":10}
```

Key targets use the same command line as the prompt. Flat key maps still apply in both modes. A slash binding has a `call` and an optional object `input`. Values are literal JSON-compatible data. A single-key `{from: ...}` object supplies `arguments`, `optional_argument`, `goal_id`, `session_id`, `queue_id`, or `active_invocation`. A missing required value rejects the command. A binding such as `/collection: {builtin: /queue}` reuses a shorthand's argument grammar. Use `/help` for the effective names and `/cli` to list the current client's operations.

## Component commands

```text
/help
/bin
/live
/bin goal
/help bin goal
/help cli
/bin goal goal_get {"goal":{"id":"GOAL_ID"}}
/bin goal goal_list {"status":"all","limit":100}
/cli goal_selection
/cli goal_select {"goal":{"id":"GOAL_ID"}}
/cli goal_choose
/cli goal_previous
/cli measurement history
/cli future_reasoning_set high
/cli future_reasoning_reset
/cli last_answer GOAL_ID
/cli queue_append {"goal_id":"GOAL_ID","queue_id":"QUEUE_ID","prompt":"work"}
/cli wizard_open {"goal":{"id":"GOAL_ID"}}
/cli detach
/live --instance RUN_UUID run steering "Preserve  this spacing"
/live --instance RUN_UUID run set_reasoning_effort high
```

Operation names, help, requests and results come from the owner contract. Supply
only input fields; the binding supplies configuration and the operation tag.
The configured endpoint's client address is used for discovery and invocation;
no failure-based address fallback exists. `/bin` and `/live` never substitute for
one another. Exact instance selection is required when the attached scope has
multiple matching live instances. Static supported-live descriptions are not
active bindings. The startup transcript shows the selected goal. Use `/bin` and
`/live` to inspect current bindings. `/bin COMPONENT`, `/bin COMPONENT --help`
and `/help bin COMPONENT` each request the selected endpoint's
description for detailed help/completion; this is optional and does not enable or
disable invocation. Typing/completion performs no I/O. Structured object input
can issue operations absent from cached descriptions; there is no UI exposure
allowlist. Component permissions, target/revision checks and native validation
remain authoritative. Model-tool profile selections are independent and unchanged.

Independent owner-described commands have no frontend-imposed execution deadline.
The CLI waits for the selected operation to settle and preserves explicit
cancellation. Owner request/configuration budgets pass through unchanged; stopping
a client does not prove remote effects stopped and never triggers automatic replay.
Discovery and live receipt/reply observation remain separate from execution.
On detach the CLI waits for a pending component command, with normal terminal
signal handling restored. Ctrl-C during that wait explicitly stops an independent
client and reports that effects may remain unconfirmed. It does not cancel an
admitted Host Run or replay the command; live owner-reply observation is unchanged.

JSON object input is the complete representation. Scalar text is available only
where the operation declares `x-mrc-text`; `OPERATION --help` shows the mapping.
A quoted token is a JSON string, including its escaping. Named options require
explicit values. Duplicate fields/options, malformed scalars and undeclared
mappings are rejected. There is no shell expansion or implicit JSON/text merge.

Only the UI spellings listed above are defined; they are not restorations of the
historical shortcut language. Other operations use `/bin` or `/live` with their
canonical input. Unknown slash commands are errors, not prompts. Keybindings can
use either a current UI command or a canonical invocation.

## UI ownership and lifecycle

`cli-session/4` owns future effort overrides, observation snapshots, picker
interactions, Goal selection, terminal handoff and submission compositions.
The frontend binds its own exact instance locally. External access requires an
explicit compositor-supplied `--live-binding FILE` containing a consumer socket
and instance UUID. It publishes the same contract; it does not scan for other UIs.
Runtime discovery cannot replace a local binding under the same identity.

`goal_choose` composes the Goal query, picker and attachment. `picker_open` instead
uses explicit candidates and returns a picker identity; poll/dismiss use that
exact identity. A selected picker result alone does not attach a Goal.
`goal_select` prepares the new attachment before switching. If presentation or
State rebinding fails afterward, failure facts identify the changed selection.
All admitted work continues after selection changes or detach.

Last-answer requests carry the expected Goal ID and reject a changed selection.
Queued prompt composition retains the ordinary
Submit package and explicit collection ID without eager execution. Submit still
prepares at dispatch. `environment_switch`, `spawn` and `wizard_open` now
return `{ "handoff_requested": true }` when the transition is staged, or false
for a dismissed/no-op selection. Acceptance is not destination completion.
The old exact UI instance closes; its caller-supplied `--live-binding` mailbox
is not carried into the fresh client. A compositor must supply a fresh binding
if external access is required. Do not replay an unconfirmed call.

Local and external operations share validation and the owner handler. External
consumption ACK precedes a potentially long composition and does not prove its
success. Correlated replies are bounded; oversize results fail visibly. Explicit
reply release ends retention/deduplication for that submission ID; never reuse it.
The session serializes compositions. While a picker owns the terminal, state,
snapshot, detach and picker controls remain available; other compositions reject
as busy. A staged transition detaches the current client; later commands cannot
address that old UI as if it were still attached.

## Operator terminal

The optional `mrc-tool-terminal` tool offers an exact argv command and absolute
working directory to the interactive CLI that submitted the Model Interaction.
Review the displayed command and target, then press **F9** to run or **Esc** to
decline. Unaccepted offers expire after 30 seconds. Accepted commands use the
terminal directly; their input and output are not captured as model-tool output.
The model receives only the structured completion status. Check actual effects
before retrying an unknown outcome.

Enable the tool on the ordinary `default-custom` runtime through
[`mrc-setup enable-operator-terminal`](../../docs/operator-terminal.md).
One-shot and unattached submissions cannot borrow another CLI. Remote use requires
explicit trusted `terminal_requester_ssh` and `terminal_targets` preferences; see
the same document for routing, target selection and the supported single-hop limit.

## Observations and normal input

`measurement` returns the exact retained producer measurement (or absence), its
source and timestamp. History measurements describe the prepared
snapshot, not fresh State totals. Observation completeness is never invented.

Shell-command counting and its separate statistics database have been removed.
For occasional investigation, inspect retained tool requests in State history
and their available artifacts instead of maintaining another derived store.
This does not add an on-demand counter or promise complete historical coverage;
submitted shell text is not proof that every command ran or succeeded. Producer
measurements and execution-size reporting are independent and remain available.

A plain prompt submits when idle and steers the active Run when one is selected.
Immediately before handling a plain prompt, the CLI refreshes Host's coherent
`SessionExecution` view; local output or a recently finished spinner cannot leave
a stale steering target selected. If refresh fails, the draft and cursor are
preserved and neither submission nor steering is attempted. While observing
active work, the CLI drains repeated Ready events and polls the exact mailbox
as a fallback, rather than relying on one stream notification. Target/phase
changes emit structural `input_route` diagnostics through Reporting.
An explicit `/cli submit_prompt` always requests a new submission and rejects a busy session.
Use `/live run steering` to steer explicitly. Ctrl-G opens the Goal picker and
command-mode Ctrl-Space selects the previous Goal. Ctrl-W runs `/cli spawn wizard`.
F6 runs `/env`; Ctrl-E retains end-of-line editing.
During a visit the source client is replaced; its draft and output viewer are not
retained. On return a fresh client attaches to the exact source Goal and may
recover the known departure trace from State as described above.
Ctrl-D or `/detach` ends the destination; a temporary visit then returns to the
source, while a permanent switch does not. Wizard opens a fixed-Goal client
with its own banner. Ctrl-G and environment-switching keys are unbound there;
canonical switch and visit requests are rejected by client policy.
The source executable's absolute path is captured at CLI startup, not when
leaving for a visit. Atomic installation while the CLI is running therefore
returns through the replacement at that same path, rather than Linux's
` (deleted)` spelling of the old inode. Before detaching for a visit, the client checks
that the saved source is a regular executable file. An unavailable source
rejects the visit while the current client is still attached. Permanent switches
have no return dependency and do not perform that check. This does
not pin a binary version: removal, access changes or a missing interpreter
during the visit can still prevent return; failure messages include the exact
attempted executable and native cause. There is no PATH, registry-default or
suffix-stripping fallback, and no retry of the destination or admitted work.
On visit return, the fresh source Console owns a detach-input boundary: a
continuing Ctrl-D/detach-key burst is ignored until 500 ms without that key,
a matching release event, or another intentional key/paste. Other input is
processed normally; no terminal-input flush or blocking sleep is used. This is
return-only, armed when the first interactive prompt starts, and is not reset
by output, resize, or picker resume. Explicit detach Repeat events are ignored
in every Console. Legacy terminals cannot distinguish auto-repeat from rapid
fresh presses; a rapid second Ctrl-D in that return window is therefore ignored
too. After quiet or another input, a fresh Ctrl-D detaches normally. Ordinary
launches and permanent switches do not get the return guard. The transfer helper
sets the internal boundary marker only on the exact reopened source and clears
it on destination launch. The marker is process-ID-bound so child commands cannot
accidentally apply it to a new independent CLI. No script output is needed.
Reasoning keys select
future UI effort through `future_reasoning_set`; active Run changes are explicit
`/live run set_reasoning_effort` requests. Ctrl-D/EOF detaches without cancellation.

The shell startup/one-shot entry points remain: `start`, `ask`, `steer`, `cancel`,
`wizard`, and `expose`. These are explicit process-entry compositions over public
contracts. Use `mrc-cli --help` for flags. Runtime/output route configuration,
profile selection, terminal rendering, input history, output-format handling,
and emergency entry reporting retain their existing responsibilities.

## Prompt recall and history notes

Command-mode prompt recall (k/j by default) follows the selected Goal ID, including when switching goals in an open terminal. Each goal has a separate journal under a sibling directory named after the configured prompt history path with a `.goals` suffix. Existing unscoped journals are preserved. Structured answers keep their root `history_note` in State. The terminal displays the user-facing answer fields. If the effective format arrives late or its admission event is missed, the CLI renders the authoritative answer at completion. Reasoning and commentary can still stream.

Turn usage statistics are not an answer-completion signal: they arrive from a
different publisher and can precede Run's final text/product. The shared CLI
therefore defers selected-activity `turn.stats` presentation only while a streamed
answer remains unfinished, including authoritative State recovery after a text
sequence gap. Intermediate usage stays live: native Run tool transitions release
that Turn's held rows, and starting the next model Turn releases earlier rows.
These boundaries are monotonic and activity-scoped; delayed older progress cannot
release usage into a newer unfinished answer. Cosmetic transcript suspension is
not completion. With no unfinished answer, usage displays immediately rather than
accumulating until the whole Model Interaction finishes.
Reading events, deduplicating request statistics, and showing errors continue
normally. Failure, cancellation, attachment closure, disconnection and activity
replacement close partial presentation and drain or clear its statistics; they
never leak into a successor activity. The buffer is bounded to 64 KiB of field
text/entry accounting and reports additional omitted statistics at finalization.
The existing exact-prefix recovery checks remain in force. This shared behavior
also applies to Witch and Wizard; no timer or answer-text heuristic is involved.

### Live-answer recovery

A sequence gap freezes the received answer prefix; later draft answer bytes are
not joined across the gap. At product delivery, earlier streamed turns must match
exactly and the last streamed turn must be a byte-for-byte prefix of its returned
text before the CLI appends only the missing suffix. This resumes the existing
JSON/Markdown presenter, preserving schema order, escapes and fenced-code state,
rather than repeating the answer or declaring a presentation interruption merely
because draft frames were missing. Reasoning and commentary remain independent.

A different returned answer is shown in full with a difference notice. A changed
format invalidates provisional parser state and defers the answer to the product.
Cancellation without a completed product retains partial/unconfirmed status;
streamed text never establishes execution completion. This is presentation
reconciliation, not transport repair or replay of a Model Interaction.

The CLI registers a session diagnostic receiver with Broker. By default it displays a model’s `inform(message)` call as a themed `[model note]` on the current Run. An observing Wizard can read the same `model.note` diagnostic through that receiver. Use `--diagnostics` to display other raw diagnostics as well.

### Reading the input measurements

The three headings describe the same request at different stages. Each total
counts its own bytes once. Indented rows explain a subtotal. The CLI rounds
values for display after adding the exact bytes, so displayed figures can
differ slightly from the total.

- **Context** shows the instructions, interaction history window
  and current user prompt. The Instructions total includes both JSON string
  quotes. The history subtotal combines recent interactions and older notes.
- **Run** shows the tool catalogue and the working input for this Turn. Run
  Scratch separates working notes from the combined Progress and Prospect
  entry. Tool results separate full results from older references. Full tool
  calls and their arguments have separate sizes. Older tool-call references
  count each compact call once, including its Turn reference.
  Input item metadata and framing includes
  the remaining reasoning item fields and syntax after counting the summaries
  and encrypted data.
- **Windows** shows bytes used for full tool results and for full calls
  including arguments. The tool-interaction count covers both sides of each
  call, including references. For example, `128/128 · 150 in Run` means the
  newest 128 of 150 interactions are included automatically. Fresh batches
  and one-request recalls can temporarily exceed the limits. Assistant-message
  Turns, reasoning summaries and encrypted items have their own counts.
  These rows add no bytes to the Run total.
- **Turn** shows the serialized request size. The CLI lists the values of
  `request.instructions`, `request.input` and `request.tools` when present.
  Request settings and framing includes all other top-level values, the field
  names and the outer JSON syntax. Each dispatch shows the response format,
  model and reasoning effort. Provider token counts appear separately.

## Building

Build the client with its matching component contracts using the [project build instructions](../../README.md#installing-and-composing-the-suite).
