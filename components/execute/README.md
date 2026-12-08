# mrc-execute

Independent Linux tool discovery and strictly sequential invocation owner.
Build with `cargo build --locked --manifest-path components/execute/Cargo.toml`; use
`mrc-execute describe --json` for the authoritative Wire request/product contract.

`invoke` accepts one bounded LF `mrc-component/1` request and starts before EOF.
Operations are `describe` and `execute`. Selected executable paths and working
directories refer to the execution host. Execute has no Artifact configuration. Configuration and defaults
come from `components/wire/src/interfaces/execute_rules.rs`, not a separate schema copy.
Input and final product bounds are 16 MiB excluding LF. Required delivery is
bounded to five seconds. Exit 0 means required production and delivery completed;
1 is production failure/cancellation/limit, 2 input rejection, 3 required delivery
failure. Partial products on nonzero exit do not establish completion.

## Discovery and routing

`describe` returns descriptions and an explicit `catalog` of tool paths and
advertised capabilities. Run retains that catalog for one interaction. `execute`
accepts either selected `paths`, or the pinned catalog with empty `paths`; it does
not rediscover catalog entries. This is an ephemeral descriptor, not a registry,
daemon or executable inode pin. A caller must not replace binaries midway through
work. Tools remain responsible for validating their own arguments and configuration.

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
{"runtime":{"gate_sockets":{"queue":"/run/user/1000/mrc/gate.sock","understanding":"/run/user/1000/mrc/understanding.sock"}}}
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
