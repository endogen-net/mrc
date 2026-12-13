# Wire

Protocol-only Rust workspace for independent executable components. Owns public
types, strict structural validation, correlation, error vocabulary and schema
projections. Contains no sockets, publication workers, clocks, stores or orchestrator.

Use `codec::decode` / `codec::encode` and the named interface types at real
boundaries. Owners validate operation semantics and effects. `describe --json`
projects these definitions directly. Rust consumers use the owning library's
types and schema functions; there are no checked-in generated schema assets.
For standalone JSON files, export to an explicit output directory:

```sh
cargo run --manifest-path components/wire/Cargo.toml --example schemas -- /tmp/mrc-wire-schemas
cargo test --manifest-path components/wire/Cargo.toml
cargo test --manifest-path tests/components/wire/fixture/Cargo.toml
```

`schemas::{request, product, output, observation, discovery, execution}` and
`report::schema()` return JSON values derived from the Rust definitions. These
replace the former uppercase embedded-text constants; callers needing text can
serialize the returned value. Other interface types expose their existing schema
functions or use `schemas::generated::<T>()`. The export utility retains the same
14 filenames and requires a destination rather than writing into the source tree.

- `component`: common mrc-component/1 one-request and product envelopes.
- `output`: target selections, result-delivery choice, framed mrc-output/2 records.
- `report`: mrc-message/2 headers and evidence frames; `message` retains outcome/code vocabulary.
- `observation` and `error_store`: bounded completion summaries and private retention/query API.
- `mrc_wire_host::host`: mrc-host/8 socket-keyed registrations, actions, process status, mailboxes.
- `mrc_wire_broker::broker`: mrc-broker/6 receiving endpoints and live attachment.
- Named owner interfaces: Goal, Setup, Submit, Run, Turn, Execute, stores and tools.

Common request optional fields are request_id, output_targets and result_delivery.
Old observation/error_socket and per-dependency channel configuration are rejected.
An omitted output_targets list is empty. result_delivery defaults to stdout for
required internal products; Host selects targets for the admitted outer action.
The envelope retains version 1 for this coordinated source replacement, which is
intentionally incompatible with older installed binaries. Host protocol is v8; Broker is v6; Gate invocation/control are v2.

Output target lists are bounded, IDs unique, kinds explicit. Components, surfaces
and RFC 6901 field pointers are optional selections. Unknown names and missing
fields are accepted and silent. The transport-only output package implements
publication without moving I/O into Wire.
Every output record includes protocol/version, trace_id, timestamp_ms, target_id,
component, instance_id, kind, surface and a values map keyed by selected JSON
pointers. Values retain their native JSON types. Timestamps come from producers.
Result payloads keep owner-specific product contracts. Auth credential products
are private dependency results and never eligible for publication.

The [output types](src/output.rs) define selections and framing. [Communication](../../docs/communication.md) explains receiver lifetime and delivery.
One-shot invocation, messages and required dependency consumption are also described
in the [Invocation contract](../invocation/README.md). Schema cannot express all
byte/OS bounds or duplicate-key rejection; the authoritative codecs enforce them.

Runtime transport is defined in src/interfaces/runtime_gate.rs (routes, protected
binding, service/config/request/reply and adapter input), src/interfaces/ssh.rs
(explicit export deployment data), and routing/src/tool_queue.rs. Wire owns no
socket/SSH/process implementation. The export utility above uses the same Rust
projections as native callers. Tool descriptions preserve
optional runtime_target in the trusted catalog; Run projects only model-visible
name/description/parameters. Endpoint discovery metadata is explicit launcher
configuration, never inferred from an executable name.

Run measures and Turn sends the same catalogue through `turn::provider_tools`.
The provider copy omits the generated Draft 2020-12 header and root title,
plus internal sensitivity and runtime-constraint annotations. Tool owners
describe any additional input requirements in their argument descriptions.
Discovery retains the original metadata and tool owners still validate inputs.

Goal's optional `runtime_workdir` is frozen into Run's `config.workdir`, then forwarded
to Execute's `config.workdir`. These are absolute tool-execution-host paths, not local
launch directories. Tool descriptions expose optional `working_directory_config` so
Execute can bind that value into each opted-in tool's existing configuration without
owning tool-specific config vocabulary. These fields are not model-visible parameters.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).

## Rust dependencies

Wire is a Cargo workspace. The root package, `mrc-discovery-protocol`, owns
shared envelopes, discovery, validation, reporting, output and transport.
Executables add direct path dependencies for the contracts they consume. For
example, Broker uses `mrc-wire-broker` and `mrc-wire-host`. Its normal build
does not depend on Context. The root integration tests use domain crates as
development dependencies.

| Package suffix after `mrc-wire-` | Contracts |
| --- | --- |
| `context` | Context requests, history windows and defaults |
| `knowledge` | Policy |
| `provider` | Auth, Turn and live control shared by Host and Run |
| `host` | Host, Queue and queue handoff |
| `broker` | Broker and its tool |
| `session` | Interdependent State, Goal, Run, Submit, Setup, and CLI types |
| `entry` | Wizard and client handoffs |
| `execute`, `artifact`, `scratch` | Execution, artifact storage, Scratch and Inform |
| `files`, `shell`, `error` | File, Git and code tools, shell tools, Error tool |
| `management` | Goal, Host, Setup and State tools |
| `routing`, `automation` | Runtime and Queue tools, queue preparation, Cron |

Keep new domain definitions in the narrowest applicable package. Add a
consumer dependency under `[dev-dependencies]` when only tests import it.
Some contracts refer to one another in both directions. For example, State
exposes runtime migration and Goal export types, and Submit uses State types.
Keeping those definitions together avoids a cyclic package graph.

Use `cargo tree --locked -e normal --manifest-path components/broker/Cargo.toml`
to inspect one consumer. Run `cargo test --locked --workspace --manifest-path
components/wire/Cargo.toml` for the whole contract suite. Each independent
consumer keeps its own lockfile. Refresh affected locks after changing path
dependencies and check that registry versions stay pinned.

The default history policy lives in [context/src/context.rs](context/src/context.rs).
A runtime can set `history.recent` and `history.notes` explicitly in its
Context selection without recompiling. A change to the compiled default
rebuilds consumers of the Context crate, including transitive consumers.

## Component command descriptions

An owner can opt an operation into independent generic command clients by marking
its existing request variant's input schema with `x-mrc-command: true`. For tagged
Rust operations this is `#[schemars(extend("x-mrc-command" = true))]` on the variant.
The variant's doc comment supplies help; the ordinary input/configuration fields
specify arguments and resource targets. No parallel command arguments schema or
frontend name registry is needed. Unannotated operations are not implicitly exposed.

Discovery **v2** adds explicit semantic `Contract.owner` metadata and a separate
`live_interfaces` list of supported `LiveDescription` contracts. Exposed independent
operations require an owner; informational contracts may omit it. Ownership is
never inferred from executable names, roles, or adapter suffixes. V1 advertisements
are rejected by V2 readers; update discovery producers and consumers together.
Component invocation, Host, Mailbox, and Gate wire versions are unchanged here.

`Contract::capabilities()` and `LiveDescription::capabilities()` are borrowed
projections of the existing schemas: owner, access mode, interface/version, target
requirement, bounds, and current outcome contract. Independent outcomes refer to
the process response/execution contract; live operations explicitly promise either
receipts or correlated owner replies through Mailbox v4. Run controls remain
receipt-only. Supported-live descriptions contain no instances
or routes. Runtime availability must come from exact live bindings, never static
metadata. The former `x-mrc-mailbox` request-schema extension is rejected.

`Contract::commands()` returns borrowed operation descriptions; `request_schema()`
materializes a request schema narrowed to that operation while retaining root
definitions. Listing/validation does not duplicate full schemas per command. Results still use
the owner's existing `Contract.response`. Discovery rejects malformed annotations,
ambiguous command identities and duplicate exposed names. Exposure is description,
not authorization, current applicability, execution success or a tool permission.
State's first adopters are `database_status`, `interaction_get`, `history_index`
and `history_read`; UI statistics are separately owned by `mrc_wire_session::cli`.

`interfaces::invocation::Endpoint.client` is an optional, nonrecursive independent
client address, defaulting to the execution address only when omitted. Both routes
use the same owner configuration/resource references. Context sources reuse this
endpoint type rather than dropping its client/discovery metadata. Existing relative
local Context source paths retain their operation-specific validation policy.

## Owner text projection

`commands::text::Mapping` reads optional `x-mrc-text` metadata on each exposed
input schema. Unique scalar positional fields and named options are checked at
discovery; generic JSON remains complete. `Command::text_input` preserves JSON
string quoting, rejects duplicate fields/options and malformed scalar tokens,
and produces input fields for normal owner request validation. No shell expansion,
envelope/configuration mapping, domain switch or runtime registry is introduced.
CLI session contracts are `cli-session/4`; independent observations remain v1.
`environment_switch` accepts an optional registered name (omitted/null selects
through the picker). `spawn` and `wizard_open` request a temporary visit. All
three return `handoff_requested` (boolean), not a child exit status; an accepted
transition detaches the originating UI before launching another client.
The `last_answer` answer result includes its recorded native `output_format`.
