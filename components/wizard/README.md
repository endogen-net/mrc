# Witch and Wizard

Run `make` to build the standalone `./mrc-witch` and the shared working components under `build/release/bin`. The bundle requires a compatible Linux loader and libraries. Launch Witch from a shell on a fresh machine or when a working environment fails. ChatGPT sign-in and model interaction use the same Auth and runtime components as Wizard.

Witch extracts its verified binaries anew for each launch and generates its entry, profiles, bindings and sockets in a private directory. Its CLI gets the environment file explicitly. Its private registry path isolates global CLI maps and Witch disables switching. Each invocation creates a new directory under `$XDG_DATA_HOME/mrc-witch/sessions/<UTC-timestamp>-<uuid>/` for its own databases. The session is archived from the first write, including when interrupted. A subsequent launch can work with a corrupt or still-open prior session. The Auth account store persists separately under `$XDG_DATA_HOME/mrc-witch/auth`. On normal exit Witch stops its private services and removes its temporary configuration and binaries.

The startup banner explains that earlier conversations are available on request. Witch can use the archive's Goal and State records to answer questions about a prior interaction. Databases from the older flat layout remain in the parent directory. Reinstalling Witch replaces the launcher. Each user gets the new bundle and a fresh session on their next invocation.

Run `make install` before asking Witch for the default or a custom setup. It uses the installed `mrc-cli init-config` and `mrc-wizard --init-config` to initialize ordinary and Wizard, respectively. Existing registrations select the existing entry. Fresh entries default to `environments/ordinary/config.yaml` and `environments/wizard/config.yaml`. An existing entry is validated and preserved. Use `--environment-config FILE` for one entry and `--environment-register FILE` or `--registry-path FILE` for the register. The default ordinary setup reuses the authenticated account via its Auth directory, sets up `default-custom` and verifies a real model turn. The portable launcher's explicit `--install-ordinary` operation remains available for shell use. A system install requires the operator to run the installation with the appropriate privileges.

Wizard uses component binaries beside its launcher, its own model settings in `runtime.json`, its selected Auth directory and its own databases, and its own Host, Broker and Gate. Use `--install` for interactive account selection and the model-access check. Use `--ps` and `--stop` for Wizard services. Follow the normal shell or Goal-local entry points for investigation. A handoff carries the selected ordinary Goal and Setup bindings. Detaching returns control to the caller through the existing foreground switcher.

When upgrading from a bundled Wizard, finish active work and stop its services before publishing shared binaries. Preserve the registered config and retained data. If the existing registry names a launcher at another path, update the Wizard launcher path explicitly after checking the shared install. The installer retains existing user-selected registrations. The old private release can remain in place while saved custom profiles referencing it are migrated.

## Internal instructions

Fixed Wizard and Witch instructions live directly in their owning Rust modules,
`src/runtime.rs` and `src/witch.rs`. Wizard's model-facing system description is
also internal; public documentation is not an executable build input. These
texts are product implementation, not separate Markdown resources to exchange
or install.

## Default setup tool selection

Witch uses the installed [Setup ordinary default](../setup/README.md#fresh-local-ordinary-setup)
for a new local installation. The editable tool profile preserves the built-in catalogue
and adds the State reader. Operator terminal is a separate selected profile. The Gate
configuration, automatic Artifact capture and recording are supplied together. Witch
handles service setup and live verification. Existing or custom installations remain
explicit operator choices.

On a new entry, `mrc-wizard --init-config --auth-directory DIR` reuses an Auth
directory. This registers Wizard and defers launching it. An existing entry with
a different Auth selection is preserved and the explicit mismatch is reported.

## Scratch and provider compaction

Ordinary setup's default catalogue and both private modes select Run Scratch and
Goal Scratch, alongside Inform and Compare. Wizard and Witch create their own
private Goals and bind Goal Scratch to those Goals through their private Gate;
choosing an ordinary investigation target does not merge the Scratch pads.
Run Scratch stays local to the current Model Interaction.

Wizard and Witch use [automatic provider compaction](../setup/README.md#provider-compaction).
The bundled profile uses the default threshold of 100,000 input tokens.
The bundled profile captures tool results under the private environment’s
`artifact.store_root`. For Witch this is the current session’s `artifacts/` directory.
`artifact_retrieve` and `artifact_retrieve_many` work through the private Gate even
when no ordinary environment is available. The `mrc_` tools keep their separate
investigation bindings.

Wizard uses a saved `runtime.json` in place of its bundled template when present.
An override needs its own `execution.artifact` selection to enable capture.
[Remove retired window keys](../setup/README.md#migrating-saved-runtime-profiles)
from any saved override and set `execution.compact_threshold` there if needed.
Witch always uses the bundled template.

These source defaults do not replace an installed Witch payload or restart a
running Gate. Existing ordinary Gate processes must load a configuration with
the `goal_scratch` owner target before Goal Scratch can be used.

## Operator terminal in Witch

Witch includes `user_terminal_interaction` for commands requiring operator input,
including credential entry. Its model supplies an exact argv and absolute working
directory; the attached CLI displays an offer requiring F9 approval (Esc declines).
The process uses the operator's terminal without transferring terminal input or
output to the model. Witch's setup instructions also enable the installed ordinary
tool on `default-custom` through Setup. Existing working profiles are not silently
modified at startup. Shared Wizard does not automatically add this tool.
See [operator terminal](../../docs/operator-terminal.md) for status and routing details.

## Investigation target

Wizard starts with `target:ordinary` in its prompt. Use `/target` to see the current choice and `/target wizard` or `/target ordinary` to change it for new submissions in this client session. The model receives the same choice shown in the prompt. Explicitly naming the other environment overrides the default for that request.

The conversation and its history references stay in the current Wizard scope. “What did we discuss?” retrieves Wizard history. “What is the goal doing now?” asks about live activity in the selected environment. The target changes how those words are interpreted. Each tool keeps its configured binding.

For a live investigation, Wizard can open a second Broker attachment to receivers already selected for an ordinary invocation. Its private Host runs the collector independently of the terminal. The model can read immediately or wait up to 30 seconds per read. Each read returns an event cursor and a status cursor. Passing both to the next wait wakes the caller on a new record, receiver loss, or a change in observer phase. Returning to the same Wizard goal can list its observers and resume reading.

The observer stores up to 8 MiB or 8,192 events per handle under private Wizard state. A read reports any missing sequence numbers and receiver failures. After the source Host reports exit, the worker drains receivers for two seconds and retains its collected tail until release. If the private Host restarts and confirms it has lost an observer, its captured events remain readable until release. A failed Host connection leaves the worker outcome unresolved. Shared receivers supply no per-invocation end marker. Records from before attachment can be investigated through their owning components.

## Environment registry (current configuration contract)

Wizard now selects its registered `environments.wizard.config` from
`environments.yaml`, with `--registry-path` / `MRC_REGISTRY_PATH` propagation.
`--environment-config` (alias `--config-path`) or the launcher's `MRC_ENTRY_PATH`
is an explicit direct selection. With a missing or malformed registry, an existing
Wizard entry can still launch when selected directly; there is no conventional-path
fallback. Initialization requires a valid or absent registry and preflights its
registration before creating an entry. A malformed registry and an invalid private
entry are not silently replaced. Use Witch to investigate and repair them. There is no fallback
to the old `mrc-wizard/config.yaml` or `runtimes.yaml`: legacy configuration remains
retained for explicit migration.

Private owner paths come from environment resources, including the existing private
State, Goal and Auth stores, `wizard.state_dir`, Host socket/units/queue database,
Broker directory/socket and Gate socket. Runtime/tool directories are explicit paths.
Generated scaffolding does not reinterpret those resource locations. Installation
registration is preflighted before provider commissioning, including Wizard-only
first install. Startup does not silently re-register Wizard or adopt ordinary config.
The shared Wizard does not own a private binary payload or provide an uninstall action.
Removing shared executables is separate from retaining or migrating user resources.

Source handoffs remain separate from destination configuration. `source_identity`
preserves pre-migration Wizard conversation namespaces, including existing ordinary
Goal conversations and the global conversation. No old history is copied/reset.
See [current instance/environment paths](../../docs/instance-paths.md) for the authoritative
contract; fresh-entry defaults do not imply startup fallback behavior.

## Verification

After building, run `python3 tests/components/wizard/witch-recovery.py build/release/bin` for the
credential-free recovery and working registration checks. Supplying the matching
`wizard-pack` as a second argument also checks private CLI attachment with fixture
Auth. `tests/components/wizard/wizard-bundle.py` describes the superseded bundled-Wizard product;
it is not acceptance of the current Witch/shared-Wizard architecture. Real account
sign-in, model/tool interaction, Goal-local handoff and return need explicit native
acceptance after the matching binaries are built and installed.

## Ordinary runtime tools

Wizard uses the existing bound tools for ordinary Host, Broker and Setup work.
Wizard and Witch bind the source Setup configuration to `mrc-tool-setup` using
`setup.directory` for the source runtime profile directory. The native Setup
interface still uses `runtime_directory`. Tool profile operations require a
`tool_directory`. Both modes obtain `set_reasoning_effort` from their own
Run, independently of the ordinary Host bindings.

With an ordinary installation and Goal bindings it can also submit a separate
Goal prompt with `mrc_runtime_submit_goal`, read the collection and manage queues.
These requests carry a model identity. An explicit tools configuration selects
the offered groups. Witch can still start without any ordinary installation.
