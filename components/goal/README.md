# mrc-goal

Independently buildable SQLite executable owning goal definitions: stable IDs,
unique names, Goal instructions, revisions, runtime-profile references, locations and
opaque scope associations, and optional model/reasoning-effort selections. It owns no history, credentials, execution, queues,
projects or workspaces. Clients supply selections when constructing requests.

```sh
cargo build --locked --manifest-path components/goal/Cargo.toml
printf '%s\n' '{"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"database_init","input":{"create_only":true},"config":{"database_path":"/absolute/goals.sqlite"}}' | mrc-goal invoke
```

Parent directories must exist. `create_only` atomically refuses existing paths;
omitting it provides repeat-safe initialization of a compatible Goal database.
Goal format 12 is distinct from State. Explicit `database_init` upgrades format 11
transactionally by adding an empty inline-tool-profile list. Format 10 is also
supported: it first renames `purpose` to `instructions`. Both upgrades preserve
text, Goal identities, revisions, defaults, resources and paths. Reads never migrate;
other older formats remain rejected unchanged. Matching clients/binaries are required.
No personal databases are modified by building or testing.

`instructions` is the single free-form Goal guidance field (empty is valid).
It replaces `purpose` in requests and results; clients must use the new spelling.
Submit includes it under a multiline `# Goal instructions` heading in the model
instructions lane. Relevant paths remain structured data, included under
`# Goal locations` in that same lane; working-directory enforcement is unchanged.

Definitions can include `"model":"chosen-model"` and `"reasoning_effort":"medium"`.
Effort uses Turn's vocabulary: `none`, `minimal`, `low`, `medium`, `high`, `xhigh`,
`max`. Omitted selections are absent goal values; Submit requires both on the
goal and does not inherit them from a profile. These are preparation selections,
not provider capability checks. `goal_update` replaces the definition; omission
clears a previous selection. Goal does not execute or resolve runtime profiles.

`describe --json` projects Wire's authoritative shapes. Operations are
`database_init`, `goal_create`, `goal_update`, `goal_get`, `goal_list`, `goal_list_directory`, and explicit
`goal_import`, `default_get`, `default_set`, `goal_delete`, and `goal_delete_directory`. Updates retain IDs and increment revision. Optional
`expected_revision` rejects stale updates with `conflict` in the same transaction,
preserving both definition and locations. Editors should supply the read revision. Lists support location
filtering and bounded ID pagination. Import preserves supplied IDs and revisions;
a conflict rejects the entire page without overwriting existing goals.

The minimal CLI has no goal migration commands. Use Goal's public explicit import
operation for separately prepared definitions; source replacement does not migrate
user databases.

One bounded JSON-line request/product per process; 16 MiB request/product bounds.
Structured errors use stderr; exit 0 means required transaction/product completed,
1 operational failure, 2 rejection, 3 delivery failure. Nonzero does not imply no
committed effects. SIGINT/SIGTERM requests bounded orderly cancellation; failures
in transaction settlement or cleanup are reported as uncertain. Optional
output targets are selected by kind/component, bounded and non-fatal.

Goals may optionally store `account`. When omitted, Submit reads Auth's configured
nonsecret default once; Run acquires that account's credentials at model-turn boundaries.
Goal does not resolve or store a global default. The current database
format is version 12; explicit initialization upgrades versions 10 and 11 only.

## Inline tool profiles

### Policy pins

A Goal can select up to 32 versioned policy documents in its `policies` list.
For example, enter `[{"document_id":"programming","revision":3}]` at the
policy prompt in `mrc-goal make` or `mrc-goal edit`, or set `policies` in a
structured Goal definition. Leaving it out means no Goal-specific policies.

The runtime still selects the Policy source in `context.config.policy`.
Submit adds Goal pins after the runtime pins, deduplicates identical pins, and
rejects conflicting revisions or a missing source instead of silently dropping
guidance. On Goal entry the interactive CLI lists the effective pins by ID and
revision; Context loads the pinned documents when a submission is prepared.
Policies are model instructions, not tool permission rules.

For existing Goal databases, run the usual `database_init` upgrade with the
updated Goal binary. Schema 13 preserves existing Goals with no new pins.

### Inline tool profiles

A definition may contain `inline_tool_profiles`, an ordered list of named ordinary
tool-profile definitions, for example:

```json
{
  "inline_tool_profiles": [
    {
      "name": "project-tools",
      "definition": {
        "tool_binaries": ["/my/project/my-specific-tool"],
        "tool_config": {}
      }
    }
  ]
}
```

This is a definition fragment. Goal validates the existing profile format and
stores the definitions, but never loads files, resolves profiles or executes tools.
Submit reads them at dispatch and combines them with runtime-selected profiles
and any request inline profiles. A repeated profile name across these selections
is a preparation error, not an override, even for identical definitions. See
[Submit's composition contract](../submit/README.md#referenced-and-inline-tool-profiles).

Omission is an empty list. Definition replacement with the list omitted clears
it; read the whole definition before revision-guarded edits. Import and list/get
preserve the inline definitions. The terminal editor preserves this field when
editing other settings; use the structured Goal API to change it. Existing tool
profile validation owns the definition format. Storing an executable path neither
deploys that executable nor grants access to it.

## Goal shell commands

`goal_get` and list/import products retain a separate `commands` collection.
Each entry has a `name`, `purpose`, literal shell `command` and optional `key`.
`goal_command_set` creates or replaces one complete entry by name. Replacing
an entry preserves its position. New entries append. Omit `key` to clear its
binding. `goal_command_remove` takes the exact name and removes its entry.
`goal_commands_set` replaces the whole collection in one operation, including
when swapping two keys. All three use the current `expected_revision` from
`goal_get`. A stale revision or invalid edit leaves the Goal unchanged.

For the terminal CLI, `key` may be a direct chord such as `ctrl+1` or `f7`,
or a command-mode binding such as `esc+1` (press Esc, then 1). The latter
returns to prompt mode immediately after selection and preserves the draft.
It does not require the terminal to distinguish Ctrl+digits. Goal stores the
binding string; the CLI interprets terminal keys and resolves the current
assignment before executing. See [CLI key behavior](../cli/README.md#personal-commands-and-keys).

Goal owns storage, validation and revisions, not command execution. The optional
`goal_commands` table is created on the first write; an absent table reads as an
empty collection without a read-time migration. This keeps command storage
separate from definition replacement and existing format-12 data. Deleting a
Goal deletes its stored commands. The model-facing Goal tool exposes the same
revision-guarded operations. CLI `/cmd` and Goal keys invoke Execute with the
selected profiles and working directory; storing a command or key is not a
new authorization boundary.

## Client-side goal authoring and local configuration

`mrc-goal make` interactively creates a goal associated with the current hostname
and exact directory. `mrc-goal edit NAME` edits a goal by name, with revision-checked
save. Both require terminal stdin/stdout and ask for confirmation before saving.
Model and reasoning are set on the goal; account is optional. Enter retains a
shown value; `-` clears an optional text value. The account picker queries
`mrc-auth invoke` for available accounts and displays their names and IDs, plus
`0. None`. Enter selects None for a new goal, retaining no account ID. On edit,
Enter retains the listed current selection; select 0 to clear it. Auth listing
failures stop authoring plainly. Goal authoring does not query Auth's default. CLI reads the selected definition through the public interface.

Structured Goal operations require the caller to supply `config.database_path`. The human authoring commands resolve the ordinary [instance entry](../../docs/instance-paths.md). An explicit installation or Goal binding preserves the existing database location.

`goal_list_directory` accepts `path`, `after_id` and `limit`; Goal supplies local
host identity. It performs exact location lookup without initializing storage.
`make` explicitly initializes storage before creating a goal; ordinary lookup
never writes or creates it.

## Explicit default goal

`default_get` with `{}` returns `{"goal":null}` when unset, or the current full
goal definition. `default_set` accepts `{"goal":{"name":"NAME"}}` (or an ID);
`{"goal":null}` explicitly clears it. Missing goals fail without changing the
selection. The stable goal ID is stored transactionally in this database, so
renames and definition edits are reflected by later reads. Creation does not
implicitly select a default. No directory match can use this user-selected
default; multiple directory matches still require selection.

`mrc-setup default-goal NAME` configures it through the public protocol.

## Deleting goals

```sh
mrc-goal delete NAME
mrc-goal delete --all
```

Both ask for confirmation (Enter cancels). Add `--yes` to explicitly skip
confirmation, including for noninteractive use. The directory command matches
this machine's hostname and the exact current directory, not child directories.
It deletes whole goal definitions, including associations with other locations,
not just the current location association. Goals belonging only to another host
or directory are left alone. No history is deleted.

Deletion removes location associations and clears the default if it references a
deleted goal, all in one transaction. A missing named goal fails with `not_found`;
an empty directory match succeeds with zero deletions. No database is initialized
by deletion, and the database format is unchanged.

The public protocol provides `goal_delete` with `{"goal":{"name":"NAME"}}`
(or an ID selector), and `goal_delete_directory` with `{"path":"/absolute/path"}`.
Both return `{"deleted":N}`.


## Execution working directory

The path-index entry marked `working_directory: true` supplies the default directory
for tools on the **executor's machine**. There is no separate goal-level workdir field.
For goal-backed submissions the precedence is:

1. Explicit tool-call `cwd`.
2. The indexed working directory, resolved when preparing the submission.
3. `/` when no entry is marked.

This goal default replaces any runtime profile's `execution.workdir`; standalone
submissions retain their explicit runtime settings. Submit freezes the resolved path
as Run's `config.workdir`; Run forwards it through Execute's existing per-tool
working-directory configuration. It never selects an executor or constructs SSH.
Goal and Submit do not canonicalize paths, expand `~`, or check directory existence.
The executor reports missing/inaccessible directories normally, without silent fallback.
The model remains free to choose another directory. Index edits affect subsequent
submissions; no watchers, active-run guards or synchronization are added.

`launch_cwd` remains a separate runtime-profile setting for launching the local
component/transport process. A remote workspace path must not be used as that local
launch directory. A remote tool adapter must declare its working-directory config
field and forward that value to its executor; this does not create a remote transport.

## Path index

Goal owns an independent index of up to 64 described locations per goal. Each
entry has a generated stable `id`, a `path`, optional `description`, and a boolean
`working_directory` marker. Descriptions say what a location is, not procedural instructions.
Paths accept absolute local paths, SCP-style `host:/absolute/path` or
`user@host:/absolute/path`, and `ssh://user@host[:port]/absolute/path`. Strings are
preserved exactly: no canonicalization, expansion, existence check or SSH connection.
Path and description limits are 4096 UTF-8 bytes each. Local paths may contain spaces.

These public operations are also exposed by `mrc-tool-goal`:

| Operation | Input | Result |
| --- | --- | --- |
| `goal_path_list` | `goal` | `goal_id`, `entries` (stable ID order) |
| `goal_path_get` | `goal`, `path_id` | `goal_id`, `entry` |
| `goal_path_add` | `goal`, `definition` | `goal_id`, new `entry` |
| `goal_path_update` | `goal`, `path_id`, `definition` | `goal_id`, updated `entry` |
| `goal_path_remove` | `goal`, `path_id` | `deleted: 1` |

`goal` is the existing explicit `{id}` or `{name}` selector. A definition is:

```json
{"path":"/work/mrc","description":"Main development directory","working_directory":true}
```

Update replaces the complete entry definition, preserving its ID. Omit the
description to clear it; always supply `working_directory`. At most one entry is marked. Setting
it clears the prior marker in the same transaction. Clearing/removing it leaves
no working-directory entry; no replacement is chosen. Duplicate exact paths within a goal are
rejected as conflicts, with the complete operation rolled back. Missing entries
fail with `not_found`, including repeated removal. CRUD does not require an
expected revision or consult active runs; mutations increment Goal's revision.

Only an absolute filesystem path can be marked `working_directory`; it is local
to whichever executor is selected. SSH locations cannot be marked, including on
updates that promote an existing entry. Unmarked entries may use SSH notation.
Adding/removing entries never creates/deletes directories, selects runtimes,
constructs SSH commands, or tracks runs. Existing `locations` remain exact
host/directory discovery associations, not execution defaults. Definition updates
preserve the index; goal deletion removes it. Definition import/export does not
include it; use path CRUD to read/copy entries separately.

Submit includes the index as factual Context metadata, including IDs, descriptions
and the working-directory marker; the UI renders it under `[context]`.
Internal hierarchical Goal names remain a separate concern.

### Internal hierarchical names

New names on `goal_create`, `goal_update`, and `goal_import` must be complete
absolute internal paths, for example `/projects/mrc/development`. Goal owns this
semantic validation; Wire retains the bounded string representation. Names are
case-sensitive and limited to 256 UTF-8 bytes. Empty segments, trailing or repeated
slashes, `.`/`..`, control characters, backslashes, and leading/trailing whitespace
in any segment are rejected, not silently normalized. Interior spaces and Unicode
are allowed. These names are independent of filesystem paths and runtime routing.
Full names are unique; equal leaf names under different prefixes are valid.

Rename/move using `goal_update` with the stable ID and the existing definition,
changing only `name`. IDs, scope/history associations, indexed paths, and runtime
settings stay intact; the normal definition revision increments. Name selectors
are exact: no leaf-name fallback. CLI lists and bubblepicker labels use full names;
picker selection uses IDs.

Within a current-format store, existing nonhierarchical names remain readable
for explicit authoring. `database_init` never guesses names.
Migrate using an explicit reviewed old-name → full-name mapping, preflight names
and collisions, back up the database, and update each goal through `goal_update`
with `expected_revision`. Each update is transactional; a multi-goal migration
must report partial completion and stop on failure, not retry uncertain writes.

## Runtime selection

The Goal selects its runtime by name. Ordered tool-profile references are stored on that runtime. Use Setup to replace the runtime profile under a revision guard.

## Active and inactive Goals

`goal_active_set` takes `goal`, a required boolean `active`, and a required
`expected_revision`. It atomically changes the status and increments the Goal
revision; stale revisions reject. New Goals are active. Deactivation is not
archival or deletion: identities, reserved names, definitions, paths, defaults,
and history remain intact. Definition replacement does not change status;
explicit import preserves it (older import entries without a status are active).

`goal_get` and `default_get` still return inactive Goals and their status.
`goal_list` and `goal_list_directory` accept `status: "active" | "inactive" | "all"`,
defaulting to active. Filtering happens before pagination. Deactivation does not
cancel a Run or detach a client. Submit rejects new Goal-based preparations while
the Goal is inactive; an admitted Run continues unchanged.

## Resource associations

Goal is the UI organizer for separately owned resources. `Goal.resources` is outside
`GoalDefinition`, with an empty default for older public import/export records:

```json
{"queue_id":null,"session_id":null,"cron_ids":[]}
```

Queue/session references use their existing opaque string IDs; Cron references
are UUIDs. `scope_id` remains the definition's history association. Lower components
create identities: State allocates scopes, Host creates sessions, and Queue
and Cron own their resources. Goal neither calls them nor validates their existence,
status, availability or liveness. No status replicas or cross-component deletion exist.

`goal_resources_set` accepts required `{goal, expected_revision, resources}` and
returns `{goal: Goal}`. It replaces all resource references and increments the revision
transactionally, including when replacing a session. Stale revisions fail with `conflict`.
The tool adapter exposes the same operation with an explicit Goal selector. Read the
actual revision; never retry after an uncertain write. Example input:

```json
{"goal":{"id":"goal-id"},"expected_revision":3,"resources":{"queue_id":"queue-id","session_id":"session-id","cron_ids":[]}}
```

Definition replacements, path changes, and deactivation preserve resources.
Deleting a Goal removes only its owned associations, not resources or scope history.
`queue_id` remains the default collection reference; `queue_ids` holds additional
collection references. Queue owns optional names and metadata, not Goal.
See [Queue storage and collection operations](../queue/README.md).
The separate `goal_resources` table is preserved by the format **10 → 11** upgrade.
Building or testing does not migrate actual databases.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
