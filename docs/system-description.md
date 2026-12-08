# Model Runtime Components

MRC composes executables with explicit bindings. Each working environment has an entry (usually `environments/<name>/config.yaml`) naming its resources and profile directories. The working register, usually `mrc/environments.yaml` under XDG config, maps names to entries and launchers. It selects a default environment. The default Goal is a separate choice owned by Goal.

Auth owns accounts and refresh. Setup resolves runtime and tool profiles. Goal owns Goal definitions and the default selection. State owns recorded interactions under scopes. Host (`mrcd`) owns process lifetime. Broker routes observations. Gate provides explicitly configured routes to components. The terminal client attaches to a Goal and presents its activity.

Ordinary is the working environment for the user's Goals. Wizard is another working environment with its own editable configuration and retained conversations. It helps investigate work and repair configurations. Witch starts from the shell when the working system needs setup or when Wizard itself cannot run. Its entry, binaries and model instructions come from its bundled release. Working-environment selection never starts Witch.
