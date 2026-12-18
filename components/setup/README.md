# mrc-setup

Setup resolves, validates and publishes runtime and tool profiles. Run `mrc-witch` from the shell for initial setup or recovery. Run `mrc-wizard` for working-environment investigations. Use `mrc-setup init-profiles` to create the built-in reference files. A bare `mrc-setup` prints the entry points.

## Fresh local ordinary setup

Ask Witch for the default setup. After the operator chooses it, Witch uses the installed
suite and the authenticated account. With a fresh register, the equivalent commands are

```sh
mrc-cli --registry-path "$REGISTER" init-config --auth-directory "$AUTH_DIR" --enable-error-retention
mrc-wizard --registry-path "$REGISTER" --init-config --auth-directory "$AUTH_DIR"
mrc-cli --registry-path "$REGISTER" environments
# Set ENTRY to the displayed ordinary config.yaml and ACCOUNT to the authenticated account ID.
mrc-setup ordinary-default --environment-config "$ENTRY" --account "$ACCOUNT" --workdir "$HOME" --create
```

Without `--create`, the last command emits a read-only JSON preview with the resolved
runtime, tool profiles, Gate and service arguments. Resolution uses executable siblings
of the installed Setup. It never needs a source checkout. Use the preview as a reference
for custom work. It describes a fresh local default, independent of any saved profiles.

With `--create`, Setup checks the executable contracts and composed tool catalogue,
publishes editable `default-custom`, `ordinary-tools`, `operator-terminal` and `gate.json`,
and requests new stores from Goal and State. State allocates the scope.
Goal creates and selects `/main` with the requested working directory. Context, recording
and the State reader share one database. Automatic Artifact capture and the Artifact
retrieval tool are both enabled. The ordinary entry must select its local Error socket
for the CLI.

Existing working files and databases are never replaced. A destination conflict stops
fresh creation. Publication is create-only per owner, without a transaction across
components. Inspect any partial results before resuming through the individual owners.
The standard preset reference files are created only if absent.

The receipt contains `runtime_file`, `gate_file`, `creation.scope_id`,
`creation.discovered_tools` and four `services` argument arrays. Witch uses the user's
service manager to run Error first and the other three commands under Observe. Setup
does not install units, start daemons, sign in, or send a prompt. Verify the saved
profile with `check-runtime` and exercise a real ordinary request after service startup.

## Discovery and checks

```sh
mrc-setup describe --json
mrc-setup check-runtime /absolute/path/to/runtimes/work.json
mrc-setup check-runtime /absolute/path/to/runtimes/default.json --account ACCOUNT_ID
```

## Saved profiles

### Catalogue and routing checks

`check-runtime` resolves and composes all referenced tool profiles using Submit's
shared composition rules, then checks the complete catalogue through Execute.
Run's shared family-admission rule checks every configured Gate target against
actual `runtime_target` descriptions, including provisionable Gate targets,
before any model request. The reverse missing-binding check also applies.
Direct tools have no routed family: never derive Gate routes from executable names
or declare invented routes tool-less to suppress a mismatch. A family failure
identifies the target, access declaration and advertised targets. Composition keeps
ordinary executable deduplication, configuration-conflict and combined-limit rules.
Checking separate profiles would incorrectly reject families supplied by another
selected profile, or overlook requirements absent from the complete selection.
Catalogue-only discovery does not provision Gate or prove its connectivity. The
check covers the runtime's referenced profiles, not later Goal/request-inline
additions, and does not infer a tool list from an empty selection or prove scoped
recording or live execution.

### Profile operations

`invoke` reads one newline-terminated `mrc-component` request with explicit Setup bindings in `config` (see environment resource references below). An empty configuration is valid only when the operation needs no omitted binding. Use `resolve` to obtain a complete runtime, and `profile_list`, `profile_get`, `profile_create`, `profile_replace` and `profile_delete` to manage its document. The corresponding `tool_profile_*` operations manage tool definitions. The component description publishes request and result schemas.

Each runtime selects its tool profiles in order. For example, a named runtime document may contain the fields below alongside its existing account, execution and endpoint configuration.

```json
{
  "tool_directory": "/home/me/.config/mrc/tools",
  "tool_profiles": [{"name": "files"}, {"name": "programming"}],
  "queue": true
}
```

Omitting the list or supplying an empty list exposes zero model tools. Omit the directory to use Setup's normal tool-profile directory. A reference can include `expected_revision` to pin the exact profile bytes. Set `queue` on runtimes that use the Host's configured managed Queue. A direct runtime can omit it.

Use `profile_create` for a named copy of a resolved preset. The built-in reference is read-only. A replacement requires a complete valid document and the SHA-256 revision of the current file. For a damaged named runtime, use the digest of its exact stored bytes and supply a valid replacement. A concurrent change produces a conflict. Deletion archives the exact file in the collection's `removed/` directory. For a legacy runtime with embedded tools, see `mrc-setup migrate-runtime-tools --help`.

## Operator terminal

To enable interactive operator commands on an existing writable `default-custom`
runtime, use the installed terminal-tool path on the executor:

```sh
mrc-setup enable-operator-terminal --environment-config /absolute/environment/config.yaml \
  --tool-binary /absolute/installed/bin/mrc-tool-terminal
```

This composes the normal revision-guarded tool-profile and runtime operations.
It preserves an existing compatible `operator-terminal` profile and rejects a
conflicting binding instead of overwriting it. It does not install binaries or
change the selected Goal. Review the returned `enabled` field. An attached CLI
still requires F9 approval for each command. See [operator terminal](../../docs/operator-terminal.md)
for configuration, outcomes and SSH routing.

## Observable model terminals

The ordinary preset selects Exec, Files, Git, Code, Artifact, Goal, Inform,
tmux, Scratch and Compare. The saved `ordinary-tools` profile adds State
history. The operator terminal has its own profile. Host, Broker and Setup
management belong to Wizard by default. Existing custom selections remain explicit.

The built-in `default-tools` selection includes `mrc-tool-tmux`. The external
tmux program is optional until the model uses that tool. For a saved custom
selection, add the installed executable to `tool_binaries` and give that exact
path an entry of `{"tmux":{}}` in `tool_config`. Submit and Run supply the
identities at invocation time. This is a direct tool with no Gate route.
See [observable Run terminals](../execute/README.md#observable-run-terminals).

## Scratch defaults

Setup's built-in `default-tools` includes Run Scratch, Goal Scratch, Inform and
Compare. `default-custom` is an editable saved runtime composed from these
defaults, not a second hardcoded catalogue. Existing saved tool selections are
preserved; include both Scratch bindings when updating an older custom runtime.
Goal-aware Submit binds Goal Scratch to the selected Goal and routes it through
the owning Gate target. Without a selected Goal, Run Scratch remains available
but Goal Scratch is omitted rather than assigned an invented Goal.

## Provider compaction

Ordinary CLI, Wizard and Witch use automatic provider compaction during a Run.
`execution.compact_threshold` sets the threshold in input tokens. It defaults to
100,000 and accepts integers of at least 1,000. The provider measures the input.
The initial interaction history and Scratch retain their own selection rules.

### Migrating saved runtime profiles

Back up the environment’s editable runtime profiles under `paths.runtime_profile_dir`
(including `default-custom.json`) and any Wizard override at `paths.config/runtime.json`.
Remove these retired keys from each `execution` object before using the updated
binaries. Their old values measured bytes or counts and have no direct token equivalent.

- `tool_call_bytes`, `tool_result_bytes`, `tool_interaction_window`
- `assistant_message_window`, `reasoning_summary_window`, `encrypted_reasoning_window`

Omit `compact_threshold` to use the default. Keep all other settings. Leave the
`default.json` preset selector and the tool profiles unchanged. Setup rejects
retired keys and does not rewrite existing files. Verify edited profiles using
`profile_get` and runtime discovery. If a caller pins a changed runtime profile
by revision, update its pin after verification. Rebuild and install the matching Witch bundle
to update its [private defaults](../wizard/README.md#scratch-and-provider-compaction).

## Provider address

A runtime can set `execution.response_url` to the complete HTTP(S) Responses endpoint. Submit and Run pass the value to Turn. Omitting it selects Turn's default provider address. Turn sends the selected bearer credential to the configured endpoint, so this field belongs to trusted runtime configuration. When using the [model simulator](../model-simulator/README.md), supply a synthetic credential and an address reachable from the host running Turn.

## Installation references

CLI and Wizard read `installation.json` under the selected entry’s `paths.config` when that binding file exists. The minimal shared settings are version, Host socket, Broker socket and runtime directory. All paths are absolute. Goal owns the selected default. An optional `goal_database` binds its registry. Wizard accepts `wizard_tools_config` and `runtime_client_config`; additional component endpoint/configuration bindings belong under `bindings`.

```json
{
  "version": 1,
  "host": "/run/user/1000/mrc/host.sock",
  "broker": "/run/user/1000/mrc/broker.sock",
  "runtime_directory": "/home/me/.config/mrc/runtimes",
  "goal_database": "/home/me/.local/share/mrc/goals.sqlite"
}
```

The example paths are illustrative. Use the actual sockets and storage selected for the installation. `mrc-setup default-goal` reads the selected Goal through its owner. A name selects an existing Goal and `--clear` clears the selection.

Callers supply the collection either as `input.directory` or through `config.runtime_directory` or `config.tool_directory`. Resolving the built-in tool preset also takes `config.builtin` with the selected Host and Broker sockets, Goal database, and runtime directory. Explicit paths in saved profiles stay authoritative. See [instance paths](../../docs/instance-paths.md).

## Environment resource references

Structured Setup requests take optional `config.resources` (a nested table of
absolute concrete paths) and `config.environment` (diagnostic identity), plus explicit
`runtime_directory` and `tool_directory`. They never select an environment registry.
Runtime and tool profile authoring may use singleton `{ "resource": "owner.path" }`
objects in supported path slots. Unknown/malformed references or relative resolved
paths fail with environment/profile/field/resource context before Run or publication.
Create/get/replace materialize the same way; stored/returned authoring documents and
byte-based revisions are not rewritten to the currently resolved values.

Built-in slots include endpoint commands/cwd and SSH config/executable paths;
runtime launch/work directory, Auth directory, recording/Context owner databases,
Artifact binary/store, Gate socket bindings, error sockets; tool binaries and history
reader paths; and first-party owner database/socket/profile-directory configuration.
Only these typed path positions are inspected. Args, instruction strings, prompts,
response schemas, identifiers, inline documents and arbitrary config stay opaque.

A third-party tool profile may explicitly opt in additional path fields using a
top-level `resource_bindings` array of JSON Pointers, e.g.:

```json
{
  "tool_binaries": ["/opt/vendor/tool"],
  "tool_config": {"/opt/vendor/tool": {"cache": {"resource": "vendor.cache"}}},
  "resource_bindings": ["/tool_config/~1opt~1vendor~1tool/cache"]
}
```

The declaration is preserved in the authoring document but removed from the typed
materialized definition. Missing pointers fail. No generic recursive interpolation
is enabled. `mrc-setup check-runtime FILE --environment-config ENVIRONMENT` supplies resources
explicitly; otherwise the selected environment supplies resource and tool-profile bindings.
Without a selected entry or registry, concrete standalone profiles can still be checked.
The command exits 0 for successful discovery, 1 for a failed discovery report,
2 for invalid input or resolution errors, and 3 for reporting/output failures.
The typed discovery outcome is separate from its diagnostic text: callers must not
infer success from text delivery or parse prose to decide it. Discovery does not
prove live execution.
Use `mrc-setup default-goal NAME --environment-config ENVIRONMENT` to select an existing
Goal in a particular entry.
`init-profiles` is an explicit convenience command using the selected environment.
See [environment paths](../../docs/instance-paths.md) and the
[migration guide](../../docs/environment-config-migration.md).


### Account-independent destination Auth resolution

`profile_auth_get` takes the same selection as `profile_get`, without requiring an
account. It returns `name`, byte `revision`, Auth `endpoint`, and owner `directory`.
Submit uses this binding before asking Auth for its default account, then pins
`profile_get` to that revision. The built-in runtime's account-dependent execution
construction remains separate. Custom runtime `auth_directory` may be a symbolic
`auth.directory` resource reference. For compatibility, omission uses Setup's
explicit environment Auth resource only for local Auth endpoints. SSH Auth must
select its owner directory explicitly; local Run/Execute placement does not change
where Auth owns its data. This operation never reads credentials.
