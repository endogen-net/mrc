# Artifact retrieval tool

`mrc-tool-artifact` exposes `artifact_retrieve` as an ordinary explicitly selected
tool. It forwards that read-only operation through Execute's generic runtime
adapter and Gate to the registered `artifact` target. Artifact and its store can
remain on Run's local host while this tool and Execute run remotely. The tool has
no direct store access, allocation, ingestion, indexing, or retention policy.

Install `mrc-tool-artifact` and `mrc-runtime-invoke` on the execution host. Include
the tool binary in the selected tool profile and supply a trusted Gate route for
`artifact` (`execution.runtime.gate_sockets.artifact`, execution-host socket path).
Gate must register the local Artifact executable with `invoke`. The model supplies
the explicit retrieval arguments in Run's retained-result reference; paths belong
to the Artifact host, not the execution host. No SSH behavior belongs in this tool.

`default-tools` includes this adapter. Custom/remote profiles must add it explicitly
when retained-result retrieval is wanted. Upgrade Run, Execute, Artifact and the
adapter together. Saving profiles does not start tunnels or services.

## Connect an existing custom profile

Retaining results in Artifact and exposing retrieval are separate selections. All
three must be present for usable older-result references:

1. The runtime selects `execution.artifact` with the intended Artifact executable
   and store root, so original tool exchanges are retained.
2. The selected tool profile includes `/absolute/bin/mrc-tool-artifact` in
   `tool_binaries` (an empty per-tool configuration is sufficient).
3. The runtime's `execution.runtime.gate_sockets.artifact` points to an explicitly
   configured Gate whose `artifact` target invokes that Artifact executable on
   the store host. Execute supplies the Gate binding to the tool.

Read and replace the named runtime/tool documents with Setup's public
`profile_get` / `profile_replace` and `tool_profile_get` / `tool_profile_replace`
operations, using the returned revisions. Preserve other tools, settings and
metadata. Do not replace an existing custom/remote route by guessing a local one.
Saving configuration does not reload Gate; if its target needs changing, the
operator manages that service separately. Verify discovery with Execute and a
bounded read through the configured Gate, not just socket/file existence.

Run's existing result window defaults to 32. Older results become retrieval
references only in model input; original history/evidence stays complete. If the
retrieval tool or retained reference is absent, Run keeps the full result instead.
A selected tool is not a guarantee of future service availability: failed reads
must remain explicit and are not automatically replayed. Settings and the tool
catalog are frozen for a prepared interaction, so profile changes apply to future
submissions, not a currently running model interaction.

`components/run/tests/artifact_window.rs` exercises the unmodified default window across 34
real command results, reads an older original through the model tool and private
Gate, and verifies that the no-retrieval-tool case retains full results.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).
