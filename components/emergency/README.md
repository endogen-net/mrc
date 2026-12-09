# Host-local emergency journal

`mrc-emergency` owns the narrow entry/preparation journal. It is a library,
not a service, observer, diagnostics publisher or alternate Error archive.

## Boundary

Independently launched application entry owners use this journal for their own
bootstrap failures, before ordinary operation starts. Gate, Broker, Error service,
Wizard joins the existing CLI and Host boundaries. Submit is the
existing one-shot runtime-preparation owner; its journal records identify it
accurately as `mrc-submit`, not as Host. It preserves
failures they observe before establishing the normal Error path. A configured
Error socket whose preparation ping fails is the last emergency case, and
preparation must stop. Successful verification ends ordinary entry/preparation journaling. Deliberately
selecting no Error service also ends that scope; it is not an emergency.

Run, Turn, State, Execute and their dependencies must not use this library.
Normal Error evidence follows observed invocation stderr to the selected Error
socket. The only post-verification exception is loss of required Error retention: lower
observers stop ordinary work and propagate both the retention failure and original available
evidence. Only the entry owner journals that escalation; lower components never use this library.
Wizard is independent of the target archive. Its own otherwise-unretained
operational failures (including required history I/O) also belong to its entry
owner, with phase `operation`, not `startup`. An already-saved interaction outcome
(including provider failure, cancellation or a limit) does not create another
emergency record. All target responses, unavailable services, inspected evidence
and failed target commands remain working data, never Wizard emergencies.

Diagnostics remain separate. Unobservable process crashes belong to host tooling;
this journal installs no panic/signal handler or external crash wrapper.

## Location and format

The executing user's `$XDG_STATE_HOME/mrc/emergency/`, or
`$HOME/.local/state/mrc/emergency/` when XDG_STATE_HOME is unset/empty. A nonempty
relative path is rejected. The host administrator must provide genuinely local
storage, including for service accounts; no runtime selects a remote destination.
Existing state-home ancestors are trusted user configuration. The `mrc` root may
be a relocation symlink. Its opened destination must be private and user-owned,
and is pinned by file descriptor before accessing children. The `emergency`
directory and journal files still reject symlinks. Group/other directory
permissions and foreign ownership are rejected, never repaired.

Each entry process instance lazily creates one `<component>-<uuid>.jsonl` file.
Directories use mode 0700 and files mode 0600, subject to the user's umask. No file
is created on a healthy path. A successful record call syncs its complete JSON
line and the MRC directory entries. Partial/unconfirmed writes return an error;
the damaged journal is not retried. There is no automatic rotation, replay,
forwarding, cleanup, database or fallback location.

The version-1 `mrc-emergency` record contains record/instance UUIDs, component and
version, PID, Unix milliseconds, phase, code, optional known trace ID, and
owner-supplied structured facts. `Record` is the offline reader shape. Recovery
readers must check protocol/version and flag an incomplete final JSON line as a
gap, not silently declare the journal complete. No recovery executable is added
here. Facts must be credential-safe: never copy argv, environment or raw config
automatically. Invalid command-line values are explicitly excluded by entry code.

If storage fails, the entry writes a final stderr notice that retention is
unconfirmed. This must not recursively invoke reporting or another journal.

## Required-retention escalation

Entry observers in Host and CLI install an explicit retention-failure receiver. Shared
Invocation observers relay an `error_path_failed` report with an `original_stderr`
attachment when required archive delivery cannot be confirmed. Each caller preserves
the received envelope and bytes, including origin, delivery facts, process settlement,
and evidence gaps; the entry owner retains them locally. Lost acknowledgement means
unconfirmed storage, never proof that no write occurred.

Emergency storage uses linked `error_path_failed`, `error_evidence_chunk`, and
`error_evidence_end` records. Chunks carry base64 original bytes and offsets; the end
records the transferred byte count and SHA-256. A missing end is incomplete. Complete
transfer of available evidence does not assert source completeness. Reporting retains
its existing credential-exclusion responsibility.

Observers use unlinked scratch files to keep pending evidence out of unbounded RAM.
These are transient invocation resources, not downstream emergency journals. Disabled
capture does not spool ordinary stderr just because an entry receiver exists.

## Consistent application pattern

The shared `Boundary` owns one lazy journal. Entry constructs it before runtime
startup, calls `failure(code, safe_facts)` for an observed failure, and calls
`finish()` at the explicit startup-to-operation transition. Finish is irreversible;
failure records at most once, including when the journal write is unconfirmed.
There is no Drop hook, global error interceptor, message matching or retry.
Application entry owns the qualification; generic Reporting and runtime children
have no journal hook. `Journal::record_or_stderr` owns the shared final-channel
notice for all explicit entry call sites.

Gate and Broker finish immediately before their service loops. Error separates
`transport::prepare` from `serve_prepared`, and finishes between them; its query
and invoke commands never enter the service-startup scope. Wizard marks its own conversation phase explicitly
and closes the failure scope before returning an already-retained failed outcome.
Help/discovery and successful startup create no emergency files.

## Existing runtime integration

CLI and Host journal observer-configuration rejection, asynchronous-runtime
startup failure and invalid command lines. Normal reporting/exit semantics remain
unchanged. Generic terminal-report functions have no journal hook.

Submit now journals its own observed entry/preparation failures through the
configured Error ping. Successful verification ends ordinary preparation journaling;
deliberately selecting no Error service also ends it. After verification, Submit
retains its own terminal preparation report through the selected Error endpoint,
independently of the Host observer selection, using shared Reporting framing and
acknowledged observation delivery. Loss of required retention preserves the report
bytes and delivery uncertainty in the Submit-owned emergency journal. It does not
resume ordinary work or retry delivery. The explicit runtime selection also controls
subsequent preparation observers and the transferred owner. No emergency selection
reaches runtime children.

CLI additionally records missing/invalid Host selection and failures during initial
configuration, Goal resolution and Host/Broker attachment. That explicit scope ends
before submitting work or entering the session loop; later runtime failures do not
invoke its startup journal. Facts preserve known causes, dependency references and
uncertainty, not a second copy of all dependency stderr.

Host separates listener preparation (configuration, ownership lock, bind and permissions)
from serving. Only preparation failure is journaled by its startup owner. Ordinary
service-loop and activity failures are not routed through a generic emergency hook.

The composed Host subprocess regression verifies a successful ping followed by archive
loss, the generated SSH invocation command with upstream selection, original binary
remote evidence, and entry-only journaling. Its SSH launcher is controlled/local;
it is not a live multi-host deployment test. Normal remote observation uses upstream
stderr reporting rather than exporting a host-local socket path. These tests do not
establish exhaustive coverage of every CLI operation or component boundary.

Tests: `cargo test --locked --manifest-path components/emergency/Cargo.toml`.

## Verification of application entries

`tests/installation/emergency_entries.py /absolute/target/debug` exercises the real Gate,
Broker, Error and Wizard executables using private temporary state and
listeners. It checks lock and bind failures, configuration/storage failures,
component attribution, native errno, argument-value exclusion, journal failure,
help/discovery, query exclusion and bad requests after healthy service startup.
It never uses installed services or starts authentication/provider requests.

Build all four applications into the supplied target directory first. Shared
journal tests cover boundary cutoff, once-only recording, permissions and the
Wizard operation-phase record. Existing application suites retain their checks.
