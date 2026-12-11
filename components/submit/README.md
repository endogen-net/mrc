# mrc-submit

One-shot Linux preparation and process replacement. Build independently with
`cargo build --locked --manifest-path components/submit/Cargo.toml`. `describe --json`
projects the public Submit interface. `invoke` accepts one bounded LF request
(maximum 20 MiB), starts without EOF, and emits no preparation product on stdout
unless the immediate caller explicitly requests the retention handoff below.

## Package and resolution

`input` selects a Goal endpoint/config/selector with optional expected revision,
or explicit standalone work. Runtime selection is a Setup profile reference with
optional expected revision, or a complete explicit snapshot. It also contains a
prompt, explicit account/model/effort/summary overrides and optional Run-owned
carry-forward. `config` selects Setup, Consolidate,
output mode and optional control mailbox. The common envelope supplies output targets.
The [standalone contract-test fixture](../../tests/components/submit/fixtures/standalone.json)
contains placeholder absolute paths and an account, not installation defaults.

Runtime preparation first calls Setup `profile_auth_get` to resolve the destination
Auth endpoint and owner configuration without an account. It then selects the account
and calls `profile_get`, requiring the same byte revision. Tool profiles are read
once through Setup. A stale captured revision rejects with
`conflict` before transfer. Model and reasoning effort are selected independently: explicit submission override,
then Goal setting, then the selected runtime profile/snapshot value. The account is selected once:
explicit override, Goal account, or Auth's saved nonsecret default. A standalone
runtime snapshot can supply its account. Submit never acquires access credentials.

The destination runtime's Auth binding governs both default-account lookup and Run
credentials. Legacy submission `auth_endpoint`/`auth_directory` fields are accepted
for compatibility but do not override it. Snapshots must carry their resolved Auth
directory to look up a default account; explicit snapshot accounts need no lookup. Saved profiles can use `auth_directory: {"resource":"auth.directory"}`.
For local Auth only, Setup can resolve an omitted directory from its explicit
environment resources; an SSH Auth endpoint requires an explicit owner path.
No caller-local directory is substituted for a remote Auth endpoint.

Runtime, Queue and Flow submission tools inherit the same Setup environment
context when their Setup endpoint matches and they have no explicit Setup config.
This propagates destination-profile resolution, not the calling runtime's Auth
account or credentials. Explicit other Setup bindings remain independent.

For `run`, selected Context builds once using the fixed scope, Goal instructions, runtime instructions
and prompt. Submit separates the returned current prompt exactly once, captures
the history head, and freezes the Run request. Scoped recording must name the same
State endpoint/database as Context. Scoped recording currently requires Context
and Run local to Submit, so those selections also have the same caller-host
interpretation during preparation, execution, and recovery. State itself may use
an identical SSH endpoint; Execute may be remote. SSH Context or Run is rejected
even when destinations and database-path strings match. Placement and source
agreement are checked after runtime resolution and Error-retention handoff,
before recovery, output/control routing, tools, Context, credentials, or transfer.
Acknowledgement-only `recover` requires local Run but does not use or require
Context. Unscoped work, work without recording, and consolidation are unaffected
by this recording check. Identical path strings on different hosts cannot establish that both components use the same State store.
Without Context, successful Run carry-forward is passed intact; no failed-run
reconstruction or budget adjustment occurs.
Run receives tagged Auth-source credentials and explicit mailbox control. It owns subsequent live growth, credentials, tools and recording.

For local Run, `mailbox.socket_path` is already consumer-visible. For SSH Run, Submit first asks the configured mailbox service for Mailbox `route`, then puts the returned remote-visible path into Run's request. Exact instance binding and optional Host-session metadata are preserved. Provisioning and correlation failures are explicit, with no local-path fallback or automatic retry. The mailbox service owns the export across Submit's `exec` handoff and retires it with the activity. SSH connection configuration used for that service-owned export must be meaningful to the service; reachability is not inferred across additional SSH hops.

`tests/mailbox_ssh_check.py --bin-dir /absolute/build/directory --sshd-bin /absolute/sshd` runs private loopback SSH/Host fixtures and real Submit/Run/Turn with synthetic Auth/provider responses. It checks local/SSH consumption, provider-visible steering/effort, route reuse, in-flight SSH steering/reasoning changes, cleanup on settlement/cancellation, and mailbox-child shutdown. It retains evidence and changes no installed service or VM. The SSH environment must permit Unix-socket forwarding; loopback coverage is not a cross-host deployment claim.

For `consolidate`, Submit requires a Goal and selected Context/Understanding,
then freezes the separate Consolidate request. There is no prompt or carry-forward
on this operation and no synthesis/publication logic in Submit.

## Optional Error selection and preparation boundary

A runtime profile/snapshot may declare `"error_socket":"/absolute/error.sock"`.
This is a socket on the preparation host, not a client choice or a service-start
instruction. The host system owns service launch. Omission deliberately disables
normal Error retention; explicit null and invalid socket paths are rejected.

After resolving the runtime, before output/Gate provisioning, tool resolution,
Context construction or owner transfer, Submit sends one correlated `ping` through
the Error storage protocol. A valid `{"ready":true}` reply is sufficient. The
exchange has a five-second deadline and bounded reply; there is no write probe,
retry or background health task. A failed ping rejects preparation with native
facts and the socket path, recorded in the host-local emergency journal.

Submit is the preparation entry owner. It journals observed failures up to this
boundary, then irreversibly closes emergency recording after success or deliberate
absence. Later errors, including failed exec or loss of the archive, cannot create
emergency records. Run, Turn, State and Execute receive no emergency integration.
See [the journal contract](../emergency/README.md).

The selection is explicit for Submit's subsequent dependency observers and passed
to locally launched children through `MRC_ERROR_SOCKET`, overriding inherited
selection (removing it when disabled). A local socket path is not exported to SSH
hosts. Full upstream evidence forwarding, including the transferred owner's own
reports reaching the runtime-selected archive, uses the shared Invocation observer.

### Immediate-caller retention handoff

Submit emits its original structured reports on stderr; it never observes or
archives those reports itself. Direct `mrc-submit invoke` has no mandatory Host
or observer dependency and may emit unarchived stderr.

Host invocations of Submit select `retention: "prepared"` and explicit
`reporting_component: "mrc-submit"` (Host protocol v32).
Host appends `--retention-handoff=local` or `--retention-handoff=remote` according
to its transport. After runtime verification, Submit emits a bounded, correlated
`mrc-retention` v2 stdout record. Its required `replacement` declares the selected
possible exec owner's reporting component and SSH transport, or null for recovery.
Host accepts common terminal settlement only from the original owner or that
replacement with exact outer trace/request correlation. The declaration does
not claim that preparation has completed or exec has happened.
A required `socket: null` explicitly disables
retention; it does not request Host's environment. Host's existing Invocation
observer captures pre-selection stderr in its existing transient evidence store,
validates the selection, and confirms readiness on stdin before Submit proceeds.
Host does not reread runtime profiles. Missing/invalid handoff, failed readiness,
or lost acknowledgement stops the invocation without replay.

For remotely launched Submit with Error enabled, the runtime must also declare
`caller_error_socket`: an absolute address on the immediate caller's host of the
**same Error service** selected by `error_socket`. The operator supplies
connectivity and lifetime (for example an externally managed socket forward).
Submit verifies its preparation-host socket; Host verifies the caller address.
Neither provisions a connection, guesses an address, or substitutes an archive.
Missing mappings fail explicitly. A mapping without `error_socket` is invalid.
Local Submit uses `error_socket` directly and ignores the remote caller mapping.

Required retention failures preserve original bytes and native causes through
existing Reporting/escalation and entry emergency boundaries. An uncertain
archive acknowledgement is not retried. Ordinary `invoke` has no handshake,
extra stdout record or acknowledgement requirement. Hosted functional results
use existing Output targets. See the [public handoff contract](../invocation/README.md#prepared-retention-selection).

## Transfer, output and lifetime

After preparation children settle, Submit writes the frozen LF request into an
anonymous Linux memfd and replaces itself with the selected executable. No input
file name, credential-bearing argv/environment, pipe-capacity wait, or supervisory
process remains. PID, process group, stdout/stderr and Host activity are preserved.
Normal execution uses Run's selected result delivery; explicit consolidation
produces Consolidate's product. The transferred owner's real exit is unwrapped.

Preparation validation reports identify the failed `field`, `phase`, and `reason`;
the reason is also the report message. Admitted failures retain operation,
trace/request IDs and the selected Goal reference even before State recording.
Native execution-validation errors are preserved. Prompts, credentials and whole
configuration values are not included. Reporting still emits these facts on stderr
when Error capture is disabled; retention does not supply missing producer facts.

Pre-transfer rejection/failure emits only Submit-owned bounded structured stderr:
exit 2 for invalid input, 1 for preparation/exec failure or cancellation, 3 for
required reporting failure. Dependency warnings are summarized with safe owner/count
facts, not copied raw. Required pipe delivery has a five-second bound; child cleanup
has a six-second bound. OS filesystem/device calls remain OS-bound. Cancellation
settles owned preparation children; a pending termination signal is not lost during
transfer. There is no execution retry, generic composition language or background
recovery engine.

The common output_targets list is forwarded unchanged through preparation and
execution. Internal calls use stdout for required products; the transferred owner
preserves the outer result_delivery choice. Submit publishes its own preparation
errors and the `preparation.completed` lifecycle surface directly to matching
targets. Its publisher is dropped before exec; Submit never becomes an output relay.
Viewer loss does not cancel the accepted host activity. Host restart is not durable
recovery. `tests/transfer.rs` exercises synthetic exec, 512 KiB input, exact PID/exit,
stale profile rejection and cancellation cleanup without a provider or daemon.

The cross-owner synthetic check `python3 tests/integration/ownership-check.py` (from the repository root) exercises real Goal, Setup, State, Context, Submit and Run with isolated stores and synthetic Auth/Turn. It verifies exact prompts, selection guards, Goal authority, carry-forward and prevention of model effects after a racing history append. Select a shared build directory with `--bin-dir`.

The optional provider check uses a real saved profile, Setup, Submit, Run, Turn,
Execute and Exec with an HTTP/SSE simulator. Only Auth is a synthetic fixture;
Host, State and VM provisioning are not exercised. With the named binaries built:

```sh
python3 tests/components/submit/provider_endpoint_check.py \
  --bin-dir "$HOME/.cache/mrc/target/debug" \
  --simulator-bin "$HOME/.cache/mrc/target/debug/mrc-model-simulator"
```

It uses fresh isolated directories, checks the tool's exact returned value at the
provider boundary, and retains evidence under the printed temporary path. It does
not install binaries, alter saved user configuration or start MRC services.
Provider selection is ordinary `execution.response_url`; see
[configuration and trust](../setup/README.md#provider-address).

RuntimeDefinition.execution.runtime carries the central Gate route map. Submit
freezes it with the existing profile snapshot; Run forwards it to Execute without
per-tool routing configuration or later profile rereads. Optional endpoint
discovery metadata is preserved as trusted deployment data. Internal Context,
Auth and recording adapters retain their existing boundaries.

For goal-backed submissions, the path-index entry marked `working_directory` supplies
`execution.workdir`; no marker means `/`. This replaces the selected profile's default.
Explicit tool-call `cwd` still wins. Standalone submissions retain their runtime defaults.
Submit freezes and forwards the path through existing Run/Execute configuration; it
does not access directories, change `launch_cwd`, select executors or construct SSH.
The same index is supplied to Context, including consolidation. Later edits affect
subsequent submissions only, with no synchronization or active-run guards.

The `preparation.completed` lifecycle surface includes `operation` and, for
context-backed runs, `turn_number`: persisted history through ordinal minus the
selected consolidation after ordinal plus one. This is presentation metadata,
not a model turn count or a new persisted counter. It is published before process
replacement; successful execution is still reported by Run, not this event.

Submit also emits `preparation.started` before resolving dependencies. The prepared
number is forwarded in Run's input; only Run's successful `interaction.admitted`
event confirms the conversational start. The CLI does not treat preparation or
process admission as State admission and does not echo the local prompt.

### Resolved selection facts

After profile/snapshot resolution and effective execution overrides, Submit emits
`selection.resolved` (`data`) through the existing selected targets. Its Wire-owned
`ResolvedSelection` contains runtime provenance (`profile` with name/revision, or
`snapshot`), the effective tool `workdir` (nullable), and `max_model_invocations`.
It does not expose credentials/account envelopes, model settings, formatted byte
quantities, or a human-readable summary. Consumers decide relevance and rendering.
This fact confirms resolution, not Run admission or provider receipt; it may precede
a later preparation failure. Existing preparation lifecycle surfaces remain available
for other consumers, even though the CLI no longer prints their generic stage names.

Goal-backed preparation reads the selected Goal's path index through
`goal_path_list`, checks the returned goal identity, and passes the entries to
Context (also through Consolidate). The marked entry supplies the execution working directory, as described above.

### Referenced and inline tool profiles

The selected runtime supplies ordered `tool_profiles` references and a
`tool_directory`. An empty directory selects Setup's own collection; an absolute
directory selects another collection on Setup's host. Submit loads each reference
once through `tool_profile_get` and checks any expected revision before transfer.
Missing profiles fail without fallback. With no selections, there are no tools.
The retired `input.tools` selection is not accepted.

Callers can supply additional ordinary profile definitions directly in
`input.inline_tool_profiles`, without installing profile files on Setup's host:

```json
{
  "inline_tool_profiles": [
    {
      "name": "project-tools",
      "definition": {
        "tool_binaries": ["/my/project/my-specific-tool"],
        "tool_config": {
          "/my/project/my-specific-tool": {"mode": "check"}
        }
      }
    }
  ]
}
```

This is an input fragment, not a complete request. `definition` is exactly the
ordinary tool-profile definition (`tool_binaries` and `tool_config`), validated
with the same rules as a saved profile. Both fields are required, even when empty.
Names use the existing profile-name syntax. Inline definitions need no Setup read,
file path or expected revision: the supplied definition is the snapshot. Runtime
profiles remain separate; inline tools do not replace a missing runtime.

Composition order is runtime-referenced profiles, Goal inline profiles, then
request inline profiles. There are at most 32 selected profiles across all three.
An omitted or empty inline list adds nothing; it neither replaces nor disables
the runtime selections. To supply tools entirely inline, select a runtime with no
referenced tool profiles. No missing-profile substitution is attempted.

**Profile identity is its explicit, case-sensitive name across this selection.**
Selecting a name more than once rejects preparation with `conflict`, even if the
definitions are identical. The diagnostic has reason `duplicate_tool_profile`,
the profile name and both indexed selection sources (for example
`runtime.tool_profiles[0]` and `input.inline_tool_profiles[0]`). Cross-source
identity checks happen before saved-tool-profile lookup, Output/Gate provisioning,
Context or execution. There is no override, fallback or silent profile deduplication.

Distinctly named profiles use the existing additive composer: exact executor-side
executable spellings are deduplicated in first-occurrence order. Identical explicit
configurations are accepted; an omitted configuration may coexist with an explicit
one. Different explicit configurations for the same executable reject with
`conflict`, identifying the profiles and executable without dumping configuration
values. There is no deep merge, precedence override, path canonicalization on
Setup's host, inheritance or recursive include.

Executable paths and configuration still belong to the selected execution
placement. Inline submission does not copy programs, establish SSH connectivity
or grant filesystem/credential access. Ordinary executable discovery is unchanged.
Submit combines definitions into the existing Run `ExecutionConfig`; Host, Run,
Execute, Gate and Gateway need no Goal-specific catalogue or execution path.
Configuration values stay out of selection diagnostics and model instructions.

Real executable regression without providers or live services:
`python3 tests/components/submit/tool-profiles.py` (build debug Setup/Submit first).

## Goal-local inline profiles

A Goal may store the same optional `inline_tool_profiles` list in its definition.
Submit reads that list with the current Goal at dispatch, then passes ordinary
definitions to the shared composer. CLI and other Goal-aware clients continue
sending the Goal reference; they need not load profile files or inject definitions.
Standalone and scoped callers can use request inline profiles without any Goal.
Later Goal edits affect later preparations, not an already prepared Run.

This boundary deliberately separates reusable profile input from Goal organization:
inline definitions are a generic submission capability, and Goal storage is one
source of those definitions. It avoids generic-profile-directory clutter and a
runtime variant for every project, without a second profile format, directory
scanning, automatic deployment or new downstream machinery.

Goal-based preparation reads the Goal's current active status and rejects an
inactive Goal with `goal_inactive` before profile resolution, Context assembly,
connectivity provisioning or transfer. It does not cancel an already admitted
Run, and does not introduce a background lifecycle guard.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

Interaction provenance: optional `input.actor` is `{"kind":"user"}` (the default)
or `{"kind":"model","id":"<stable submitter identity>"}`. Submit carries it into
Run recording; it does not change the prompt's provider message role. It is not a
runtime-profile setting or a security identity. See State's schema-11 upgrade notes
before deploying this contract with existing interaction history.

## Acknowledgement-only recovery

The `recover` operation accepts the ordinary Goal/runtime selection and a
`submission.previous_trace_id`. It reuses resume's public State `interaction_recover`
call, acknowledging a prior pending interaction as completion unknown while preserving
its evidence. It does not resolve tools, provision Gate/Output routes, build Context,
start Run, or create a new interaction. An inactive Goal may still be acknowledged.
It emits no stdout product; exit 0 confirms successful preparation/acknowledgement
(or no configured recording), not completion of the original task. Nonzero or
uncertain exit must not clear the caller's retained Queue handoff. Normal Error
selection and failure reporting remain in effect.

### Queue preparation

The explicit `queue` operation uses `submit_queue::Request` from Wire. Its config
contains the selected Host socket and a bounded per-exchange deadline. CLI and
runtime clients send the existing start, edit, delete or stop intent to this
executable. Submit reads packages through Host's public Queue contract, validates
its own request shape, and prepares the replacement or continuation. It owns the
recovery prompt, previous State reference, fresh execution identity and graceful
stop text. This operation does not resolve credentials, run a model or change
profile permissions. An abandon acknowledgement uses the existing `recover`
operation as a separately scheduled activity.

Host receives opaque packages through `queue_replace`, `queue_resume` and
`queue_abandon`, and caller-prepared mailbox control through `queue_stop`.
Replacement checks the current task identity/text and cannot edit an active
reservation. Queue retains original text separately from opaque invocation bytes;
its store never interprets Submit configuration or constructs AI instructions.
A failed or lost acknowledgement leaves the original in-flight package retained.
No caller automatically retries a mutation after transport uncertainty.

## History reader and model access

Windowed history requires a State reader for the selected Context scope. For a local ordinary runtime, select the complete `mrc-tool-state` executable in a tool profile, set its `state.database_path` to the Context State database and configure its `state` Gate route. Recordings use the existing recording binding. Runtime profiles without Context keep their existing input path.

A bound executable can declare `history_reader` in its tool profile. Set `binary`, the exported operation `name`, and `database_path`. Supply `scope_id` for a fixed scope. For a remote State owner, specify `state_ssh` in order from Submit to the store, using the same connection definitions as the Context and State endpoints. This declaration describes the deployed binding. The operator owns the Gate target and its destination. Wizard generates the declaration from the same inputs used to bind its private State tool.

Submit checks this selection before transferring to Run. Run verifies the operation against the actual catalogue entry from that executable before contacting the provider. Each routed component must have a model-visible tool family. Put a deliberately unexposed routed component in `execution.tool_less_targets`. A contradictory catalogue, missing reader, or invalid history mode fails the interaction. A read-only Context can use existing notes. Persisting new interactions and notes requires a recording binding.

With the default answer format, a windowed submission requests an `answer` and a `history_note` from the same model call. For a custom JSON schema, add a required string property named `history_note`. It can be a paragraph covering what was asked, the outcome and outstanding work. In full-history mode the caller's answer format passes through as before.
