# Goal tools

`mrc-tool-goal` exposes `goal_create`, revision-guarded `goal_update`, read-only `goal_list` and `goal_get`, plus `goal_path_list`, `goal_path_get`, `goal_path_add`,
`goal_path_update`, and `goal_path_remove`. It adapts model arguments to Goal's
public executable operations; Goal owns persistence and all index semantics.

```text
Execute -> mrc-tool-goal -> mrc-runtime-invoke -> Runtime Gate -> mrc-goal invoke
```

No store access in this tool, new daemon, path-based routing, filesystem effects,
active-run checks or remote-work integration. Unmarked Goal paths are descriptive metadata.
The `working_directory` marker supplies the executor-local default for subsequent
submissions; it cannot be set on an SSH location.
Updates are full replacements of `{path, description?, working_directory}` and retain stable IDs.
See [Goal](../../goal/README.md#path-index) for index semantics.

## Named Goal commands

Use `goal_get` to read the saved commands and revision. To bind a new command,
call `goal_command_set` with that revision and a complete named entry:

```json
{"goal":{"name":"/projects/demo"},"expected_revision":3,"command":{"name":"archive","purpose":"Package sources","command":"make dist","key":"f7"}}
```

Update the same name to change the shell command, purpose or binding. Remove
one entry with `goal_command_remove` using `name` and the current revision.
Use `goal_commands_set` for a deliberate bulk replacement or atomic key swap.

## Build and deployment

```sh
cargo build --locked --manifest-path components/goal/Cargo.toml
cargo build --locked --manifest-path components/tools/goal/Cargo.toml
```

The root Makefile includes the tool in normal builds/installs. No personal profile,
Gate configuration, installed binary or database is modified by building. Goal
format 10 rejects older stores unchanged, including `database_init`. Deploy
matching Goal and clients; no data migration is provided by this release.

Register the existing Goal executable in the chosen Gate's `targets`:

```json
"goal": {"command":"/usr/local/bin/mrc-goal","args":["invoke"],"cwd":null}
```

In Execute configuration, add the tool executable to `paths`, set
`runtime.gate_sockets.goal` to that Gate's socket, and provide:

```json
"tool_config": {
  "/usr/local/bin/mrc-tool-goal": {
    "goal": {
      "database_path":"/absolute/path/on/gate-machine/goals.sqlite",
      "timeout_seconds":10
    }
  }
}
```

`goal_list` accepts optional `location`, `after_id`, and `limit` (default/max 100),
using Goal's public pagination. It does not need a current-Goal binding.
Each list entry carries ID, name, revision, active status, scope, runtime reference
and the associated session ID when present. Command changes return the Goal ID,
revision, command count and the saved or removed name for single-command edits.
`goal_get` returns the full public Goal definition and revision. Neither changes
CLI attachment, defaults, or selection.

Each Goal-targeted input takes an explicit `goal: {id: ...}` or `goal: {name: ...}`. Omission
requires a trusted `goal.current_goal` selector supplied in configuration; the tool
never guesses a current goal from working directories or recent activities. Prefer
stable IDs for durable bindings. An explicit input selector overrides that default.
No automatic current-goal injection is added in other components. A Goal named in
conversation does not establish a trusted binding: pass its known ID explicitly.
After a missing-selection error, correct the selector rather than retrying `{}`.
Location filters use stored host labels; do not replace a known label with `local`.
Reuse verified Goal facts within an interaction instead of rediscovering them,
unless there is reason to suspect they changed.

Execute supplies the reserved `runtime_gate` binding automatically. Direct tool
invocations must supply it explicitly alongside `goal`:

```json
{
  "runtime_gate":{"adapter_binary":"/usr/local/bin/mrc-runtime-invoke","socket_path":"/absolute/gate.sock"},
  "goal":{"database_path":"/absolute/goals.sqlite","current_goal":{"id":"GOAL-ID"}}
}
```

Model arguments cannot override database or transport bindings. Remote location
strings do not select a Gate or executor. All operations affect the Goal database
on the configured Gate machine, regardless of locations stored in the index.

## Protocol and verification

Side-effect-free `describe --json` and `describe_tools` work without services.
`invoke` consumes one bounded JSON-line request (1 MiB) and emits a correlated
component product (16 MiB maximum). Unknown/duplicate input fields are rejected. When the common envelope is valid,
operation-input/configuration rejection returns a correlated product with
`result_complete: false` and a bounded structured `error` (code and explanation),
alongside the rejected diagnostic and exit 2. For example, an omitted Goal selector
without a trusted current-Goal binding explains that an explicit selector is required.
Execute can deliver that result to the model and continue the batch; the tool never
guesses a Goal or contacts Gate for a rejected operation. Malformed common envelopes
remain protocol rejections without a product.
Optional observations/results/errors use normal selected output targets, forwarded
to Goal. Hosted `result_delivery: targets` applies to the outer tool product;
Goal's required product still returns through the normal Gate exchange.

Adapter cancellation, deadlines, bounded delivery and uncertain settlement follow
the existing runtime tool lifecycle. Operations are never automatically retried,
replayed or redirected to direct database access. A lost mutation acknowledgement
does not establish that the mutation failed.

```sh
cargo test --locked --manifest-path components/goal/Cargo.toml
cargo test --locked --manifest-path components/tools/goal/Cargo.toml
cargo test --locked --manifest-path components/wire/Cargo.toml --test goal_paths
# With debug builds of Goal, tool, Execute/adapter and Gate:
python3 tests/integration/runtime/runtime-goal.py
sh tests/installation/make-install.sh
```

The real-process harness uses a temporary database and Gate/socket, performs CRUD,
checks working-directory replacement/removal and error propagation, and exercises unchanged
Execute discovery/retained catalog routing. It never uses personal services.

## Active and inactive Goals

`goal_active_set` reversibly deactivates/reactivates a Goal using `active` and
`expected_revision`. It accepts an explicit Goal or the trusted current-Goal
binding. Read status/revision with `goal_get`. `goal_list` defaults to active;
use `status: "inactive"` or `"all"` to find and reactivate Goals without attaching
to them. Deactivation preserves all data, does not interrupt the active Run, and
blocks future submissions. It is not final archival/deletion.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).

## Goal definition management

`goal_create` accepts `{definition: ...}` using Goal's complete public definition:
`name`, `instructions`, `locations`, `scope_id`, `runtime_ref`, and optional `model`,
`reasoning_effort`, `account`, `tool_profiles`. Goal validates canonical names and
owns identity allocation and storage. Creation does not attach/select the Goal,
create directories, initialize storage, or resolve runtime/tool profile names.

`goal_update` accepts `{goal?, definition, expected_revision}`. Read `goal_get`
first, retain the settings to preserve, and supply the complete replacement.
The model tool **requires** a nonnegative revision; stale revisions fail without
changing the Goal. Omitted optional fields are cleared. Rename preserves the
stable ID; active state and the separate path index are not part of this replacement.
Changes apply to later submissions, not ongoing interactions. `locations` are
legacy descriptive associations, not filesystem operations or path-index edits.

Both operations use the existing `goal` Gate target and trusted database binding.
Tool exposure is explicitly configured; neither changes its own capabilities.
After an uncertain response, inspect the Goal rather than blindly retrying a write.

## Resource association replacement

`goal_resources_set` takes required `goal: {id}|{name}`, `expected_revision`, and
`resources: {queue_id: string|null, session_id: string|null, cron_ids: UUID[]}`.
Unlike optional current-Goal selection for other tools, this write requires an explicit
selector. Returns the full Goal result with revision incremented exactly once. Stale
revisions fail. Association replacement (including sessions) does not query/create
resources or check Host liveness. Definitions are unchanged. Never retry an uncertain
mutation; read back the Goal. Deploy with Goal format 10 and matching Wire contracts;
older stores reject unchanged, with no automatic or implicit data migration.
