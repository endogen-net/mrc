# Host submission Queue tools

`mrc-tool-queue` manages **the same Host-owned submission Queue as `/queue`**.
It replaces the old text-only Queue adapter; there is no compatibility fallback
or second consumer.

```text
model → Execute → mrc-tool-queue → runtime adapter → Gate (target: runtime)
      → mrc-runtime-client → Host public Queue operations
Host → ordinary Submit → Run
```

## Tools

`queue_create` takes no input and returns a Queue-owned UUID. All other operations
require that explicit `queue_id`, independently of any UI organizer.
`queue_start` also requires an open Host `session_id`; stored items have no session.

| Tool | Additional model input | Effect |
| --- | --- | --- |
| `queue_create` | None | Create a persistent empty Queue collection; no start. |
| `queue_add` | `prompt`, optional `runtime` profile and ordinary Submit selections | Store an ordinary model-attributed client submission; no start or autostart change. |
| `queue_list` | Optional `after_number` (default 0), `limit` (default 16, maximum 100) | Queue mode, autostart, active/unresolved references and a page of numbered previews. When `more` is true, pass the last item’s `position` as `after_number`. |
| `queue_read` | `invocation_id`, optional `offset`, `max_bytes` | Read a retained package/handoff in byte chunks; defaults 0 and 65536 bytes. |
| `queue_edit` | `number`, `prompt` | Edit a pending prompt, preserving its selections and number. |
| `queue_delete` | `number` | Soft-delete; interrupted work uses Host's State acknowledgement. Running/stopping work cannot be deleted. |
| `queue_restore` | `number` | Restore a deleted item at its original position without starting it. |
| `queue_start` | `session_id` | Start pending or interrupted work through ordinary admission, without changing autostart. |
| `queue_stop` | None | Autostart off; request a graceful handoff through ordinary steering. Already-dispatched tools finish normally. |
| `queue_autostart` | `on` boolean | Control continuation. Enabling while idle does not launch anything. |

Numbers stay stable while the queue exists. Deleted rows are cleared and numbering
resets when no pending/in-flight work remains. Restart leaves draining stopped;
interrupted work retains its recovery references. There is no resume, clear,
hard/soft-stop, kill, or direct extraction tool.

`queue_read` returns `queue_bytes` with `invocation_id`, `offset`, `total_bytes`,
`bytes` (JSON byte array), and `handoff`. Read until `offset + len(bytes)` reaches
`total_bytes`; chunks can split UTF-8/JSON. This is submission storage, **not**
the model's handoff transcript: retrieve that from the referenced State interaction.
Other operations return `queue` with Host's current structured status. Adding also
returns the submitted package's `invocation_id`, retained on uncertain delivery
for inspection; do not blindly retry mutations. A start/stop acknowledgement is
not proof of successful execution, handoff production, or settlement. Inspect
`queue_list`, ordinary activity inspection, State and Broker Output as appropriate.

## Explicit enablement

1. Configure the manually launched Host with `--queue-database /absolute/path/submissions.sqlite`.
2. Configure Gate's `runtime` target to execute `mrc-runtime-client invoke`:
   ```json
   {"runtime":{"command":"/usr/local/bin/mrc-runtime-client","args":["invoke"],"cwd":null}}
   ```
   This is the `targets` object in Gate configuration, not a full configuration file.
3. In the selected runtime profile, provision Gate target `runtime` (or explicitly
   supply that target's invocation socket through `execution.runtime.gate_sockets`).
4. Select `/usr/local/bin/mrc-tool-queue` in a tool profile. Its per-binary trusted
   `tool_config` is `{"runtime": CLIENT_CONFIG}`, where `CLIENT_CONFIG` is the same
   [runtime-client configuration](../runtime/README.md#installation-and-selection) used by
   runtime submission tools: Host/Broker sockets, Submit endpoints and settings,
   runtime directory, tools selection, and `actor_id`.

Execute injects `config.runtime_gate` from the prepared `runtime` route; do not
save it in the tool profile. Queue tools are not added to unconditional defaults,
and saved profiles are not automatically rewritten. Use coordinated current
Host, runtime-client and tool binaries. Old Goal-keyed / `database_path` Queue tool
configuration and Gate target `queue` no longer expose this interface.

The shared composer builds the same unresolved Submit request as `runtime_submit`,
using trusted actor `{"kind":"model","id":actor_id}`. It supplies the Host control
binding for steering, but does not resolve runtime sockets, provision output routes,
or open a receiver while enqueueing. Ordinary Host admission/Submit do that later.
Model arguments cannot supply actor identity, executable paths, sockets, databases,
or a replacement submission package. Pending edits preserve the original actor.

No tool reads private databases, starts services, retries uncertain mutations, or
interprets model success. Only Host owns draining and activity lifetime.

## Focused verification

```sh
cargo test --manifest-path components/tools/runtime/Cargo.toml
# Build Host, Gate, Execute, tools/runtime and tools/queue into a common target directory:
python3 tests/components/tools/queue/acceptance.py --bins /absolute/target/debug
```

Acceptance uses private real Gate/Host processes and a deterministic Submit/control
fixture. It covers all ten operations, package reads, attribution, non-starting
autostart, stable numbers, pending edits, soft delete/restore, steering stop and
recovery references. It is not a live provider or remote execution acceptance.

The collection exists even after numbering resets. Unknown collections are rejected;
autostart alone never chooses a session or starts execution. Current Host protocol
is v21; old Queue packages/databases are rejected without automatic migration.
