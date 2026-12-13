# mrc-execute

Independent Linux tool discovery and strictly sequential invocation owner.
Build with `cargo build --locked --manifest-path components/execute/Cargo.toml`; use
`mrc-execute describe --json` for the authoritative Wire request/product contract.

`invoke` accepts one bounded LF `mrc-component/1` request and starts before EOF.
Operations are `describe` and `execute`. Selected executable paths and working
directories refer to the execution host. Execute has no Artifact configuration. Configuration and defaults
come from `components/wire/execute/src/execute_rules.rs`, not a separate schema copy.
Input and final product bounds are 16 MiB excluding LF. Required delivery is
bounded to five seconds. Exit 0 means required production and delivery completed;
1 is production failure/cancellation/limit, 2 input rejection, 3 required delivery
failure. Partial products on nonzero exit do not establish completion.

## Discovery and routing

`describe` returns tool descriptions, the `catalog` of registrations and the
discovery exchanges in `result.discovery`. Run keeps that catalog for the
interaction. When `execute` receives executable paths it performs discovery
and returns the discovery evidence alongside the batch. A discovery failure
retains the partial exchanges.

With a supplied `config.catalog` and empty `paths`, Execute uses those
registrations directly. The response omits `discovery` on this path. The
original discovery remains available in a recorded Run. The batch still
reports each attempted call, including failures and capture evidence.
The catalog pins descriptions and paths for this interaction. Executable
files can still change, so keep them in place until the work finishes.
Tools validate their own arguments and configuration.

`describe` alone accepts `config.catalog_only:true` (default false). This returns
the real catalogue without requiring runtime bindings, so Setup can compare the
complete selected catalogue with explicit or provisionable Gate requirements
without inventing socket paths or connecting to Gate. It is not a readiness check.
Normal discovery and **all** execution still validate routes; `execute` rejects
`catalog_only`, including when given a catalogue obtained in that discovery mode.
No tool calls are made by either discovery mode. Upgrade Setup and Execute together
to use the catalogue-only check.

Tool processes and their stdout/stderr are owned by Execute. Cancellation and
limits stop new calls and settle owned processes. Unconfirmed settlement is
failed/uncertain. Deadlines default to zero/unlimited; explicit positive limits
remain enforced. Process cleanup and required output delivery are separately bounded.

Direct-child exit is observed concurrently with pipe handling without reaping
the process-group leader. After exit, an unfinished exchange gets a two-second
final-drain phase, then reports `subprocess_post_exit_drain_uncertain` and enters
the existing bounded TERM/KILL cleanup. All group signals precede leader reaping;
failed exit observation revokes signalling. Known leader status and channel EOF
remain separate facts, and cleanup does not erase uncertainty about tool effects.
This final-drain phase does not limit still-running tools.

## Completed delivery and retained evidence

Each completed call supplies `id`, `name`, `status:"completed"`, no failure, and a
`delivery` object with `output` and `reference`. Execute establishes correlated
protocol delivery and process/channel settlement before marking completion.
Run coordinates durable retention separately; forensic `exchange` and
`response` data are retained evidence, not instructions to re-adjudicate the tool.

A tool's valid domain result can report command failure, a refused file operation,
or uncertainty about an operation and still be a successfully delivered tool
result. Execute and Run do not scan arbitrary domain JSON for an error, judge its
usefulness, or automatically retry commands. Missing invocation completion or
required capture is an owner-level failure.

Capture is optional (`config.capture`, default false). When selected, Execute uses
private temporary directories for request, protocol, diagnostic, process, and
opted-in tool-output capture. Before its terminal product it emits correlated
`mrc-execute-capture/1` frames: bounded base64 chunks with relative path, byte
offset, and explicit EOF. Transfer preserves bytes beyond inline excerpts. Only
owned exchange files are transferred, not arbitrary tool-created trees. Scratch
storage is removed when the invocation exits; it is not durable evidence.

Run consumes those frames with backpressure and invokes Artifact locally through
its public allocation/append/index contract. Execute never invokes Artifact,
opens its store, or implicitly adds retrieval tools. Run attaches retrieval
references only after required capture is acknowledged. Transfer/storage failures
are explicit and do not justify retrying tool effects. A missing terminal product
or EOF cannot establish complete retention.

Execute's delivery has `reference:null`; Run supplies durable references. Tool
result bodies remain opaque: any scratch capture paths inside a tool's original
result describe producer-side capture, not durable paths consumers can open. Use
Run's `reference.retrieve_response` with the explicitly selected
`mrc-tool-artifact` adapter to retrieve the original protocol bytes through Gate.
Run and Artifact may remain local while Execute/tools run over SSH, with no shared
filesystem. Index/preview failures are supplementary and do not erase completed
work. Upgrade Run and Execute together for this capture-stream contract.

The common output_targets list passes explicitly to tools. Each producer publishes
its own selected frames directly. Omission selects no live output. Capture transfer
uses Execute's protocol stdout, not Broker or Gate. Required structured diagnostics
remain secret-safe and bounded.

## Runtime component routing

The Wire-owned `config.runtime` group is one central map:

```json
{"runtime":{"gate_sockets":{"queue":"/run/user/1000/mrc/gate.sock","state":"/run/user/1000/mrc/state.sock"}}}
```

The paths are interpreted on Execute's host. An empty map is valid without
runtime tools. Unused routes cause no connections. A selected tool declares
`runtime_target` in trusted discovery metadata; the retained catalog preserves
it. Missing selected bindings fail with `runtime_route_missing` before tool
invocation. Run forwards routes through discovery and invocation but omits this
metadata from the model's tool definitions.

`tool_config` retains domain configuration keyed by the selected executable.
Execute derives `config.runtime_gate = {adapter_binary, socket_path}` for each
runtime tool. Profiles cannot set that reserved field, and model arguments never
supply it. The adapter executable is **mrc-runtime-invoke beside the running
mrc-execute binary**, with no PATH lookup. Build/install both together. A runtime
tool run directly must explicitly supply this binding itself.

`mrc-runtime-invoke invoke` accepts the Wire `AdapterRequest` (one JSON line,
stdin then closed), invokes exactly one Gate connection and returns one Gate
`Reply`. It uses no SSH command, topology lookup or domain logic. A forwarded
socket is an ordinary socket to it. Unknown/lost exchanges report uncertainty
without a second attempt. See [Gate](../runtime-gate/README.md) for frames,
limits and process facts. Runtime tool domain stores may be on another host;
Execute never probes their paths.

## Working-directory default

`describe` and `execute` accept optional `config.workdir`, an absolute execution-host
path. It is carried independently of model tool arguments and is not used to launch
local wrappers or checked against Execute's filesystem.

A trusted tool description may declare `working_directory_config`, the top-level
configuration field accepting its directory default. Execute overrides that field
in the invocation-only tool configuration when `workdir` is supplied. This uses the
existing tool config path, including runtime adapters, without guessing tool names.
Tools without this capability are unchanged. The built-in exec and files tools opt
in using `default_cwd` and `cwd`. Explicit shell input `cwd` still wins over its default.
Metadata cannot select protected `runtime_gate` or `capture_directory` fields.

## Public tool-call activity

Selected `data` surface `tool.call` emits `dispatched` (request ID, tool name,
opaque arguments) immediately before invoking an admitted tool, then `completed`
with transport status, process settlement and effects uncertainty. It never
interprets shell-specific arguments or includes tool output/configuration.
Restricted progress/diagnostic observations remain unchanged. The existing
request ID is propagated to the tool and its own public surfaces. Delivery is
bounded/best-effort through ordinary output targets; see [Output](../output/README.md).

### Temporary capture cleanup

Execute explicitly removes its private scratch capture before publishing its final
product, including when discovery, configuration or transfer fails. Removal failure
is `cleanup_failed` with uncertain settlement and a nonzero exit, not success or a
silent destructor error. Completed per-call facts and already transferred bytes
remain evidence; aggregate batch settlement includes this required cleanup. If an
operation also failed, its failure is retained. No hidden cleanup retry follows a
reported failure; crash/SIGKILL cannot promise removal.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

## Observable Run terminals

Ask MRC to “Use a visible terminal to SSH into the VM and run the build.”
The model can use `terminal_open` to start a fresh interactive Bash shell on the
executor. The CLI prints an **Observe on executor** command. Run that command
in a separate terminal as the same user on that machine. If Execute runs on
another host, connect there first. The command attaches a read-only tmux
client. Use the default tmux prefix **Ctrl+B** followed by **D** to detach.
MRC uses a dedicated tmux socket with the standard temporary directory. If
your observer shell sets `TMUX_TMPDIR`, unset it for the attach command.

Each model input uses a short-lived native tmux control client, detached after
the write. This keeps command delivery independent of tmux's selection of an
attached read-only client. It does not change observer permissions, resize the
terminal or replay failed input; tmux remains the only persistent terminal service.

Within a Goal, the observer stays attached to the same session. Opening a
window or sending input selects it. Closing the last Run window leaves a
waiting window. The next Run that uses a terminal opens a new shell in the
same session. A Run using only `exec` has no terminal to show. The idle session
stays available after detaching. Once no work needs it, you can remove it with
`tmux -L SOCKET_NAME kill-session -t observe`, using the exact socket name
from the printed attach command.

| Operation | Behavior |
| --- | --- |
| `terminal_open` | Opens a new shell in the executor workdir or an explicit absolute `cwd`. Returns a Run-local handle and attach command. |
| `terminal_write` | Sends a single-line `command` with Enter, literal `text` without Enter, or a named `key`. Use text and keys for interactive programs. |
| `terminal_read` | Returns the screen with up to 500 earlier lines on request. The last 64 KiB of text are available per snapshot. |
| `terminal_list` | Lists this Run’s open handles. |
| `terminal_close` | Closes one handle or `all` handles owned by this Run. |

The outer shell signals prompt readiness and the previous command’s exit code.
A bounded `wait_ms` of up to 10000 changes how long a call waits for that
prompt. A running command continues after this wait. Programs such as SSH
have their own prompts, which you can inspect through the screen. If Bash
exits or is replaced, there may be no final prompt or exit code. The screen
combines stdout and stderr. Use `exec` for exact capture or isolated work.

Submit supplies the selected Goal ID. Without a Goal, a Host session UUID
can provide the observer scope, falling back to the Run for standalone use.
Run binds its own ID and requests cleanup through the selected Execute
endpoint on completion, failure and cancellation. On a shared Linux host the
pane also checks the Run PID and process start time. If Run and Execute are
separated by SSH, an abrupt loss of Run or transport can leave remote windows
alive. Check that executor before repeating work. Closing a PTY cannot undo
effects or guarantee termination of disowned jobs or remote work.

The adapter requires Bash and tmux on the executor when used. It starts Bash
without startup files or a persistent history file. The observer session has
a minimal account environment. Each window receives the executor’s SSH agent
socket if available. Terminal input and snapshots can appear in model context,
tool records and artifacts. Keep secrets out of them. Use
`user_terminal_interaction` for commands the operator must handle personally.
