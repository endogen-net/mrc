# Environment configuration migration

An **environment** selects a deployment and concrete stores. A **runtime profile**
selects a composition within it. Goal IDs, scopes, recorded runtime references and
already-admitted requests do not change when the configuration is relocated.

## Selection and ownership

The only implicit registry is `$XDG_CONFIG_HOME/mrc/environments.yaml` (or
`$HOME/.config/mrc/environments.yaml`). The registry has an existing named `default`
and maps `environments` to absolute `config` and `launcher` paths. Plain CLI uses its
current binary with the default environment; only an explicit foreground spawn uses
the destination launcher. `--registry-path` propagates across launches.
`--environment-config` selects an environment directly, without requiring a healthy registry.
It cannot contradict an explicit named selector.

Environment files contain concrete `paths.config`, `paths.runtime_profile_dir` and
`paths.tool_profile_dir`, and owner-scoped `resources`. Resources are full database
filenames, independently bound socket paths, or directories for multi-file stores.
The environment does not replace the owning component's validation. Setup resolves
explicit resource references in documented profile path slots; model instructions,
schemas and arbitrary tool objects are not interpolation templates. Structured
requests remain concrete and need no registry. Stored revisions cover stored
profiles, not a rewritten materialized copy.

This separation prevents relocating a config from accidentally selecting a fresh
Goal database, a different State history, or the same path on a different SSH host.
Placement defaults belong to explicit initialization, not runtime fallback.

## Do not activate a migration while implementing it

A source update is not a live configuration cutover. Keep previous binaries,
registries and configs available. Do not restore credentials from redacted source
review archives. Do not rename or copy live databases to fit a recommended layout.
Prefer explicit references to existing stores and profile collections. Even when a
fresh profile directory is called `runtime-profiles`, an existing `runtimes` directory
can remain the selected concrete collection during migration.

Before staging, inventory these values read-only:

- Registry default, launcher destinations, symlink spellings and targets.
- Concrete resources per owner **and authority**; service arguments and listener
  paths, not only client socket bindings. Ordinary, provisioning and Gateway Gates
  may be separate authorities.
- Profile names, order, revisions and State bindings in recording, Context and the
  history reader. Preserve the selected history policy and schema requirements.
- One known Goal/scope/interaction; the existing per-goal recall filename; Wizard
  global and goal-scoped conversation IDs. Never include prompt bodies or DB dumps.
- Wizard's independent config, Auth directory, shared binary directory (and any
  retained legacy private bundle), theme, short socket aliases and persistent
  Host/Broker paths. Witch recovery must not require a working ordinary or Wizard
  environment. Keep its credentials and conversation stores separate from both.

Preserve `source_identity` as the **old source config pathname**, including its stored
symlink spelling. Wizard uses it to retain the prior conversation namespace even
when the new config path changes. Registry default changes are not identity changes.

## Explicit preview/staging helper

`scripts/migrate-environment-config.py` uses only Python 3's standard library. It
accepts an explicitly reviewed JSON plan. It does not parse old YAML, infer resource
locations, migrate profiles, copy credentials, provision services or activate a
registry. Old files are read only for bounded hashes and metadata. JSON output is
valid YAML accepted by MRC. A plan must not contain credential values.

A synthetic plan (replace every `/example` path with an inspected absolute path):

```json
{
  "version": 1,
  "registry": {
    "source": "/example/config/runtimes.yaml",
    "stage_directory": "/example/config/registry-stage",
    "default": "ordinary"
  },
  "environments": [{
    "name": "ordinary",
    "source": "/example/config/config.yaml",
    "stage_directory": "/example/config/ordinary-stage",
    "launcher": "/example/bin/mrc-cli",
    "paths": {
      "config": "/example/config",
      "runtime_profile_dir": "/example/config/runtimes",
      "tool_profile_dir": "/example/config/tools",
      "cli_preferences": "/example/config/config.yaml"
    },
    "resources": {
      "goal": {"database_path": "/example/data/goals-v4.sqlite"},
      "state": {"database_path": "/example/data/state.sqlite"},
      "understanding": {"database_path": "/example/data/understanding.sqlite"},
      "auth": {"directory": "/example/config/auth"},
      "cli": {
        "prompt_history_dir": "/example/state/prompt-history.jsonl.goals",
        "exec_stats_path": "/example/state/exec-stats.sqlite",
        "last_goal_path": "/example/state/last-goal.json"
      }
    }
  }],
  "backup_inputs": ["/example/config/runtimes/development.json"]
}
```

The example resources are not a complete service deployment. Add the inspected
Host, Broker, Gate, Error, Flow, Artifact and Wizard resources required by the
selected operations. No resource is guessed by the helper. Add every original
profile/config being changed to `backup_inputs`; keep originals in place. Existing
CLI preference files and present local command/key maps are inventoried automatically.

```sh
python3 scripts/migrate-environment-config.py /absolute/reviewed-plan.json
python3 scripts/migrate-environment-config.py /absolute/reviewed-plan.json --stage
```

Preview writes nothing. Staging writes only new, private (0700) sibling directories
and owner-readable (0600) files:

- Each environment's `config.yaml` with its old `source_identity`.
- `environments.yaml` in the separate registry stage, pointing to staged configs.
- `BACKUP-MANIFEST.json`: exact input paths, resolved paths, final link targets,
  hashes, sizes, owner/group and modes, plus output hashes and rollback selections.

**The manifest is a backup inventory, not a credential backup or a copy of the
originals.** Originals are the retained rollback copies. Keep a separately secured
backup if needed, using the owner's operational backup procedure. No database,
Auth file, private key or token is copied by this helper.

Stage directories must neither occupy nor contain a retained runtime/tool profile
collection, nor sit inside one. These checks use resolved paths as well, so a
directory alias cannot bypass profile protection, even for an empty collection.

All existing outputs are preflighted. Identical repeats leave bytes and timestamps
alone. Changed sources, different occupied outputs, dangling sources, output links,
unknown fields and nonabsolute resource paths fail rather than overwrite. Files are
published individually using atomic no-clobber links. A late failure can leave some
new staged files; the error lists the completed publications. It never rolls back or
modifies originals and never retries an uncertain activation (there is no activation
operation). Review partial staging before proceeding.

### Keep map scope explicit

Global maps live beside the **selected registry**. Local maps live in the selected
CLI settings directory (beside separate CLI preferences, otherwise `paths.config`).
The helper requires a distinct new registry stage and copies no global maps. This
preserves existing local reach without silently promoting an ordinary-only file to
all environments. A deliberate shared map can be added after review. Each map has
its own default `mode: merge` or explicit `mode: replace`; null disables a binding.
See [CLI documentation](../components/cli/README.md) for precedence and canonical access paths.

## Validate, then authorize activation separately

First run disposable tests, including:

```sh
python3 tests/environment-config-migration.py
```

Use the updated binaries with `--registry-path` pointing to the staged registry.
Inspect effective owner inputs with request-capturing fixtures before touching live
services. Verify the same State database reaches recording, Context and the reader;
repeat after changing only the fixture resource. Test SSH endpoints on their actual
authority; report inaccessible remote checks separately, not as local successes.
Classify pre-existing profile errors independently from migration defects.

Then compare live values and known record identities read-only against the inventory.
A parser pass is not proof that a service uses the intended store. New source must
not imply production migration, remote validation or provider acceptance.

Activation needs a deliberate choice of binaries, registry and service arguments.
Only publish the selected registry after its referenced files exist and have passed
owner validation. Coordinate changes against active sessions. Preserve custom
launchers and unrelated mappings/defaults. On rollback select the original binaries,
original registry and original configs recorded in the manifest; no database rollback
should be necessary because this migration does not move or rewrite stored data.
