# Setup profile tools

`mrc-tool-setup` exposes runtime-profile and tool-profile CRUD through Setup's public protocol:

| Tool | Arguments |
| --- | --- |
| `tool_profile_list` | `{}` |
| `tool_profile_get` | `name` |
| `tool_profile_create` | `name`, complete `document` |
| `tool_profile_replace` | `name`, `expected_revision`, complete `document` |
| `tool_profile_delete` | `name` |
| `runtime_profile_list` | `{}` |
| `runtime_profile_get` | `name` |
| `runtime_profile_create` | `name`, complete `document` |
| `runtime_profile_update` | `name`, `expected_revision`, complete `document` |
| `runtime_profile_delete` | `name` |

```text
Execute → mrc-tool-setup → mrc-runtime-invoke → Runtime Gate → mrc-setup invoke
```

Setup owns the collection, profile validation, SHA-256 revisions, writes and
archival. The adapter has no direct file access or direct-execution fallback.
Read returns the document, resolved runtime, metadata, revision and writable flag.
Update replaces the document using the revision from read, rejecting stale writes.
Create validates before publishing, never overwrites, and sets a fresh
`metadata.created_at_ms`. Supply a real account reference in the document; CRUD
neither logs in nor verifies credentials. A read's resolved `runtime` can serve as
a starting document when copying a built-in reference; the built-in `document`
itself is not an editable runtime. Optional trusted `setup.account` is used only
for resolving that built-in on read, not as a creation or update fallback.

Delete moves the file, preserving its exact bytes, into **`removed/` directly under
the configured profile directory**. For example:

```text
runtimes/personal.json
  → runtimes/removed/personal-1792500000000-<uuid>.json
```

The filename includes removal time in Unix milliseconds and a collision-resistant
suffix; the receipt includes `name`, `removed_at_ms`, and absolute `archived_path`.
Publication and archive moves use Linux `renameat2(RENAME_NOREPLACE)`; collisions
never overwrite. Removed profiles are excluded from listing and cannot be selected
through ordinary lookup. No purge or restore operation is provided. Built-in
references and the reserved `default` profile cannot be mutated.

CRUD never selects a profile, changes defaults or Goal associations, changes an
already prepared Run, initializes recording storage, invokes configured components,
contacts providers, or starts/restarts services. Validation uses the same runtime
contracts as normal preparation; it is not an operational health check. Deleting a
referenced profile leaves that reference unchanged, so a later preparation fails
until the caller explicitly selects an existing profile.

## Read-only tool-profile inspection

`tool_profile_list` and `tool_profile_get` use the separate, explicit trusted
`setup.tool_directory` configuration on the Setup/Gate machine. There is no fallback
to `setup.directory` (the runtime-profile collection). An absent tool directory
rejects a tool-profile operation before dispatch; existing runtime-profile operations
continue to work without it. Configure, for example:

```json
{"setup":{"directory":"/absolute/path/to/runtimes","tool_directory":"/absolute/path/to/tools","timeout_seconds":10}}
```

List excludes `removed/`. Get returns the complete original document, validated
`definition`, name and SHA-256 revision. Neither operation selects a profile,
executes its tools, changes Goal preferences, or grants capabilities. Runtime
`setup.account` is not passed to these reads. Model arguments contain only a name
(or `{}` for list), never directories, endpoints or executable bindings.
## Explicit tool-profile management

`tool_profile_create`, `tool_profile_replace` and `tool_profile_delete` reuse
Setup's public write operations against the explicitly configured collection:

```json
{"setup":{"directory":"/absolute/path/to/runtimes","tool_directory":"/absolute/path/to/tools","timeout_seconds":10}}
```

Including a mutation tool grants access to its operation; there is no additional
write-permission switch. Model arguments cannot select a collection or change
target bindings. Document validation, revision checks and filesystem permissions
still apply, just as for runtime-profile management.

A valid common envelope with rejected operation arguments or configuration returns
an `invalid_request` product with `result_complete:false`, preserving trace/request
correlation and a rejected stderr report. This happens before Gate dispatch.
Malformed common envelopes do not
establish correlation or produce a product.

Create accepts a complete tool-profile document and never overwrites a saved
profile. Replace requires the SHA-256 `expected_revision` returned by
`tool_profile_get`; it replaces the entire document, rejecting stale revisions.
Setup validates the tool definition before publishing it. Create and replace
return the original document, validated definition and current revision.
Delete takes only `name`, following Setup's existing non-revision-guarded soft
delete contract. It preserves exact bytes in the tool collection's `removed/`
directory and returns the archive receipt. No permanent deletion is exposed.

These tools do not select profiles, change Goal references, execute configured
tools, or change an already prepared interaction's catalog or permissions. Saved
changes affect future preparation only. Deleting a selected profile leaves its
references unchanged and can make future preparation fail. Lost acknowledgements
remain uncertain and are never automatically retried.

## Build and deployment

```sh
cargo build --release --locked --manifest-path components/setup/Cargo.toml
cargo build --release --locked --manifest-path components/tools/setup/Cargo.toml
# Install matching owner and adapter (requires permission for the destination):
sudo install -m 0755 components/setup/target/release/mrc-setup \
  components/tools/setup/target/release/mrc-tool-setup /usr/local/bin/
```

The normal root Makefile includes the tool in builds and installation. Building
or installing does not change profiles, Gate registration or running services.

Add this target to the chosen Gate's `targets` configuration:

```json
"setup": {"command":"/usr/local/bin/mrc-setup","args":["invoke"],"cwd":null}
```

In Execute configuration, add `/usr/local/bin/mrc-tool-setup` to `paths`, set
`runtime.gate_sockets.setup` to that Gate's socket, and provide:

```json
"tool_config": {
  "/usr/local/bin/mrc-tool-setup": {
    "setup": {"directory":"/absolute/path/to/runtimes","timeout_seconds":10}
  }
}
```

For a saved deployment, configure
the selected tool profile’s `tool_binaries` and `tool_config`, plus the runtime
profile’s `execution.runtime.gate_sockets.setup`. The profile directory must exist and is interpreted
**on the Setup/Gate machine**. Point it at the collection used by the intended
Submit deployment. The model supplies names/documents, not directories, sockets,
executables or timeouts. Execute derives the protected `runtime_gate` binding;
for direct tool invocation supply it explicitly:

```json
{
  "runtime_gate":{"adapter_binary":"/usr/local/bin/mrc-runtime-invoke","socket_path":"/absolute/gate.sock"},
  "setup":{"directory":"/absolute/path/to/runtimes","timeout_seconds":10}
}
```

Apply Gate configuration through the normal explicit deployment procedure; no tool
registers itself or restarts Gate. Fresh discovery/preparation exposes the tools;
an already prepared Run's catalog is not changed.

## Protocol and verification

Side-effect-free `describe --json` and `describe_tools` require no Gate or profiles.
Requests use the standard one-shot component envelope and JSON-line framing.
The tool accepts at most 1 MiB; the constructed nested Setup request must also fit
Gate's 1 MiB bound, including its envelope and selected output targets. Oversized
requests fail before dispatch. No increase to Gate limits is made. Responses are
bounded at 16 MiB; Setup's direct protocol retains its existing 20 MiB limits.
Errors retain Setup's codes and uncertainty. Lost mutation acknowledgments are not
proof of failure and never trigger automatic retries.

```sh
cargo test --locked --manifest-path components/setup/Cargo.toml --test profile_protocol --test runtime_files
cargo test --locked --manifest-path components/tools/setup/Cargo.toml
# After debug builds of Setup, the tool, Execute/adapter, and Gate:
python3 tests/integration/runtime/runtime-setup.py
sh tests/installation/make-install.sh
```

The integration harness uses only temporary profiles, sockets and a temporary Gate
process. It covers all ten tools, tool-profile collection isolation and original Unicode content,
direct mutation access, no-overwrite creation, validation/revision rejection, exact archival,
and unchanged Execute discovery/catalog routing. No live authentication or provider
requests are needed.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).
