# Environment selection and concrete owner paths

## Selection

`$XDG_CONFIG_HOME/mrc/environments.yaml` names environments using
`default` and `environments.<name>.{config,launcher}`. Both destination paths must
be absolute. `MRC_REGISTRY_PATH` or `mrc-cli --environment-register PATH` (also `--registry-path PATH`) selects a registry
before preferences or global CLI maps are read. Its parent directory is the global
map scope. The local map scope is the directory containing `paths.cli_preferences`
when specified; otherwise it is `paths.config`.

Plain `mrc-cli` uses the named default with the current CLI executable, not the
registry launcher. `--runtime-name NAME` selects another environment;
`--environment-config FILE` is a direct override, independent of registry contents.
`mrc-cli environments` inventories registrations without contacting services.
`mrc-cli keybindings --json` shows effective global/local key bindings and unsets.
Foreground `/cli spawn NAME` uses the registered launcher. Registry choice is
forwarded through Wizard and child clients.

Missing/malformed registries, unknown names, invalid/missing defaults and dangling
symlinks are errors. Old `runtimes.yaml` and conventional `mrc/config.yaml` are
explicit migration inputs only, not fallback configuration. `init-config` is an
explicit ordinary-only initializer, irrespective of the current default; it refuses
legacy layout adoption without migration. Wizard installation explicitly registers
Wizard; ordinary startup never repairs registrations. The first registration is
the default. Existing default and custom launcher selections are retained.

## Environment document

Required paths are `config`, `runtime_profile_dir`, and `tool_profile_dir`.
Optional `cli_preferences` selects preferences. All must be literal absolute paths.
Legacy `data`, `state`, and `auth_directory` roots are rejected. `resources` is a
nested table of concrete absolute owner paths, including third-party path tables.
It is not an interpolation language. An environment may keep every existing live
resource path while moving only these small configuration documents.

| Consumer | Authoritative resource |
| --- | --- |
| Goal convenience CLI | `goal.database_path` |
| State convenience CLI / recording / history reader | `state.database_path`, passed explicitly to the respective owner |
| Understanding convenience CLI | `understanding.database_path` |
| Auth convenience CLI and local Submit/Run selection | `auth.directory` |
| CLI Host / Broker | `host.socket_path`, `broker.socket_path` |
| CLI prompt history / execution statistics | `cli.prompt_history_dir`, `cli.exec_stats_path` |
| CLI last selected Goal | `cli.last_goal_path` (when omitted, CLI uses per-entry navigation state under XDG state) |
| CLI-owned operator Mailbox stderr | Optional `cli.error_socket` on the CLI host. A process-level Error selection takes precedence. |
| Private Wizard | `wizard.state_dir`, State/Goal/Auth resources above, `host.units_path`, `host.queue_database_path`, `gate.socket_path`, `broker.directory` |

Broker owns its directory and listens at `<directory>/control.sock`; Wizard
rejects disagreement with the explicit `broker.socket_path`. Private Wizard does
not infer endpoints from root directories, `sockets.json`, or an implicit `/tmp`
fallback. A migration must inventory actual service flags as well as old metadata.
New environments receive explicit values at initialization; loading them creates
no stores. Existing resource paths are never overwritten or relocated by selection.

Installation files are version **2** with only `version` and `bindings`. Bindings
select component endpoints/configuration, not another owner-resource map. Version
1 and its Host/Broker/Goal/profile-directory fields require explicit migration.
Standalone structured component clients retain concrete-path operation without a
registry. The registry is only a human-facing convenience boundary; Submit, Run,
Context, Gate and tool execution receive resolved concrete owner configuration.

## Profiles and CLI maps

Runtime/tool profile documents may contain `{ "resource": "state.database_path" }`
in documented path slots. Setup receives `resources`, optional `environment`, and
both explicit profile directories in its request configuration. It materializes
paths before typed validation, including get/create/replace. Returned raw documents
and byte revisions retain authoring references. Instruction text, prompts, schemas,
arguments, arbitrary tool data and UI labels are never recursively interpolated.
Third-party opt-in JSON pointers are described in [Setup](../components/setup/README.md).
CLI State query and `/last` use these same Setup bindings.

CLI aliases, keybindings and vocabulary use compiled defaults, registry-global
files, then local files. Merge is default; replace and explicit unsets are supported.
A removed compiled key does not reappear through terminal hard-coded dispatch.
Prompt history uses the exact declared directory (no appended `.goals` suffix).
Legacy preferences cannot silently contradict resource paths.

## Foreground source identity

`MRC_SOURCE_HANDOFF` points to a private temporary file, owned until the child
exits. It carries source identity, Goal/session/activity facts and component
interfaces; destination environment selection remains separate. Wizard resolves
source operations through those source bindings, never its destination stores.
`source_identity` optionally preserves the old source entry pathname for existing
Wizard conversation keys. A global launch keeps `/wizard/global`; ordinary legacy
Goal names and nonordinary path-based namespaces remain stable across staging.

## Migration and lifecycle

Use the explicit [migration guide](environment-config-migration.md). The helper
previews by default, stages only sibling candidates under an explicit plan, and
never activates them or copies credential bytes. Its manifest inventories hashes,
links and ownership of retained originals; it is not a copied backup.
Service configuration, installation, live cutover and provider acceptance are
separate deliberate operations. Environment selection does not restart daemons.
