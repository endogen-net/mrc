# Environment entries

The human-facing registry is `$XDG_CONFIG_HOME/mrc/environments.yaml` (or
`~/.config/mrc/environments.yaml`). `MRC_REGISTRY_PATH` selects another absolute
registry; `mrc-cli --registry-path PATH` also forwards that choice to children.

```yaml
default: wizard
environments:
  wizard:
    config: /home/example/.config/mrc/environments/wizard/config.yaml
    launcher: /usr/local/bin/mrc-wizard
```

A present registry must name an existing default. Invalid files, dangling links,
unknown names and relative paths are errors. There is no legacy startup fallback.
Plain CLI uses its own executable on the selected environment. Launchers are for
foreground switching, not implicit ordinary startup. An explicit `--environment-config`
bypasses registry selection; the registry's parent still selects global CLI maps.
`mrc-cli environments` prints names, configuration paths, launchers and the default.

```yaml
paths:
  config: /home/example/.config/mrc/environments/ordinary
  runtime_profile_dir: /home/example/.config/mrc/environments/ordinary/runtime-profiles
  tool_profile_dir: /home/example/.config/mrc/environments/ordinary/tool-profiles
  # Optional; selects CLI preferences only, not the local maps directory.
  cli_preferences: /home/example/.config/mrc/environments/ordinary/cli-preferences.yaml
resources:
  state:
    database_path: /storage/existing/state.sqlite
  goal:
    database_path: /storage/existing/goals.sqlite
  auth:
    directory: /storage/existing/auth
  host:
    socket_path: /run/user/1000/mrc/host.sock
  broker:
    socket_path: /run/user/1000/mrc/broker/control.sock
  cli:
    prompt_history_dir: /storage/existing/prompt-history.goals
    exec_stats_path: /storage/existing/exec-stats.sqlite
```

All path values are literal absolute paths. `paths.data`, `paths.state` and
`paths.auth_directory` are deliberately rejected. Owner resources are concrete;
roots never re-derive or move an existing database, directory or socket. Owners
require the resource they consume. Explicit initialization alone creates default
entries. The first registration, including Wizard-only, becomes the default;
conflicting bindings fail and existing custom launchers/defaults are preserved.

An optional `source_identity` absolute pathname preserves the original Wizard
conversation namespace during a staged migration. It is identity data, never a
resource/endpoint retargeting instruction. See [instance paths](../../docs/instance-paths.md)
and [explicit migration](../../docs/environment-config-migration.md).
