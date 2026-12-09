# Component ownership

MRC lets an operator choose where model interaction, tool execution and retained history take place. For example, a tool can run on a remote host while the interaction history stays on the operator's machine. This is why the components take explicit resource and endpoint selections and can be composed independently.

## Resources and Goals

The component that creates a resource owns its identity and lifecycle. A [Goal](../components/goal/README.md) can associate a Host session, a State history scope and one or more Queue collections. Keeping these as references lets a client organize work without making every lower component depend on Goal. Removing an association does not cancel a process or delete the referenced store.

[Setup](../components/setup/README.md) resolves runtime and tool profiles. [Submit](../components/submit/README.md) combines the selected runtime, Goal or explicit scope, account and optional Context into a prepared invocation. A runtime selects its tool profiles. Goal instructions and locations enter the provider's instructions lane. Locations remain structured data so execution can independently select a working directory. A component receiving a prepared invocation can work without access to the user's Goal registry.

## Scheduling, storage and execution

[Host](../components/host/README.md) owns session ordering, process lifetime and Queue draining. [Queue](../components/queue/README.md) owns durable collections, item revisions, reservations and retained in-flight packages. Host enables storage through an explicit Queue database binding. Keeping scheduling separate allows a client to inspect a retained package after interruption without starting or replaying it.

[Mailbox](../components/mailbox/README.md) owns live delivery, consumption acknowledgements and owner responses. Host can own the Mailbox child process while using its public interface for these operations. A live command is addressed to an exact instance because its meaning and effects depend on that instance's state. A command bound to an instance that exits cannot be silently redirected to its successor.

[Run](../components/run/README.md) sequences the interaction. [Turn](../components/turn/README.md) owns the provider exchange and its retry decisions. [Execute](../components/execute/README.md) routes model-requested tools. Host can supervise any of these processes without deciding whether a model answer was useful or an external action should run again. A client can detach while hosted work continues.

## Internal definitions and user data

Fixed model instructions, database creation/migration statements, built-in
themes, CLI command/keybinding/vocabulary defaults and the Wizard runtime
template belong directly in their owning component's Rust code. They
are implementation details with one built-in definition, not separately
exchangeable Markdown, SQL or theme files. This avoids a second source-resource
inventory in installation and publication rules. Existing parsers can still
interpret internal string constants; no duplicate loader is needed.

Bundled defaults change with the implementation and require a rebuild, even
when expressed as JSON or YAML. Keep their existing parsing and validation in
the owner rather than maintaining separate source assets. This does not remove
user-saved command/keybinding maps, personal vocabulary or Wizard's editable
`runtime.json` override.

Database statements are program logic, not user records. Actual databases are
created through their owners at the selected data paths, never in the binary
installation directory. Explicit user configuration, instruction overrides and
personal theme files remain separate, editable inputs. Tests and supporting
programs are source in their own right; this decision does not remove Python or
shell tests or permit arbitrary data files in a publication whitelist.

## Documentation placement

Public documentation belongs in the root `docs/` tree or in files named
`README.md` within approved publication source trees. Component usage and
protocol contracts belong in the component README; shared explanations belong
in root `docs/`. Do not create component-local `docs/` trees or separate Markdown
protocol/update notes. Remove obsolete rollout narration rather than carrying it
into current reference documentation. Private development notes remain in
`dev-local/`.

The root `publication.json` is the authoritative filesystem whitelist, independent
of the Git index. Markdown is selected through root `docs/**/*.md`, `README.md`
rules within approved source trees, and exact root filenames such as
`CONTRIBUTING.md`. Do not add `components/**/docs/**/*.md`, arbitrary Markdown,
or special instruction Markdown filenames.

## Test placement and maintenance

External tests belong in the root `tests/` tree, grouped by the component or
cross-component behavior they verify. Keep fixtures and helpers beside their
consumers; only genuinely shared utilities belong in `tests/support/`. Small
Rust unit tests can remain with implementation code. Cargo manifests explicitly
declare relocated integration-test targets so normal Cargo discovery remains
usable without a second test runner or registry.

A test earns retention by protecting supported behavior, a consequential failure
boundary or a reproduced regression. Do not retain retired-interface tests,
one-off build wrappers or generated verification logs as a permanent suite.
Examples consumed by tests are fixtures; maintained usage examples belong in a
README or root `docs/`, not in an unvalidated parallel example collection.
Operational setup helpers are not tests and must not be hidden among them.

External test data belongs under `tests/components/<owner>/fixtures/`, including
data consumed by inline Rust unit tests. Publication selects JSON and PEM data
through `tests/**/fixtures/**/*.json` and `tests/**/fixtures/**/*.pem`, not
repository-wide patterns. Matching a filename does not replace synthetic-content
review. A private-key fixture also requires a separate exact-content hash approval
in the publication system; its test-only purpose does not authorize other keys or
changed key material. Keep the fixture's consumer and purpose documented. These
inputs are test material, not installed product defaults.

Use focused checks for the affected behavior. SSH, live-provider, interactive
and installation checks have explicit prerequisites and are not implicit default
work. Keep investigation evidence under `dev-local/`, not the source test tree.
The [test README](../tests/README.md) describes the layout and entry points.

## Contracts and placement

[Wire](../components/wire/README.md) defines shared types, framing, structural validation and schema projections. Owners interpret their own operations, validate domain constraints and report effects. Clients can discover owner commands and present them without maintaining an independent command catalogue. The [Invocation library](../components/invocation/README.md) provides local and SSH transport. Each caller still owns its dependency's required product and the meaning of an incomplete exchange.

Wire schemas are projections of the owning Rust types, not checked-in generated
JSON compiled back into those libraries. Maintaining both creates a stale second
representation and unnecessary build inputs. Native consumers use the existing
types/schema functions; non-Rust consumers can use discovery or explicitly export
standalone schema files outside the source tree. Removing generated assets does
not remove schema access or replace codec/domain validation with schema checks.

A path is interpreted on the host that uses it. Equal path strings on two hosts do not establish a shared file or database. Submit therefore checks the placement of Context, Run and State before admitting scoped recording. The [Submit README](../components/submit/README.md) gives the supported combinations.

[Communication](communication.md) explains how work and output reach different participants. [Error reporting](error-architecture.md) describes who can establish a cause, an observed effect or a durable record.
