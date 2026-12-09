# mrc-model-simulator

A standalone scripted HTTP **Responses provider**, not a model emulator or a
second MRC runtime. It can be built/copied independently of this repository's
other components. No MRC crate, executable, database, configuration directory or
service is needed to run it. Scenario data may describe any compatible client's
requests. A separate harness supplies tools and judges system outcomes.

## Architecture and ownership

The [component frame](../../docs/component-frame.md) explains the ownership and lifecycle boundaries. It is an external HTTP service, not an `mrc-component invoke` endpoint;
adding a competing copy of MRC envelopes or discovery schemas is not its job.

| Module | Owns |
| --- | --- |
| `scenario` | Versioned scenario admission; the engine only receives admitted data |
| `engine` | Request expectations, current exchange, explicit advancement |
| `responses` | External provider JSON and SSE representation |
| `http` | HTTP routing/framing, bounded request acquisition, settled connection writes |
| `evidence` | Create-new private JSONL evidence; no State/Output/Error substitution |
| `service` | Sequential listener/exchange lifecycle, joins the owners above |
| `main` | Explicit CLI configuration, signals, readiness/final stdout, exit status |
| `json` | Internal strict JSON admission, including rejection of duplicate keys |

The engine has no network, file, clock, runtime, VM or database knowledge. The
service has no detached tasks, request retries, restart/resume or script hooks.
Unexpected requests fail visibly; they never cause invented responses or skipped
steps. The simulator never executes a tool or connects to `mrcd`.

**Extension rule:** ordinary coverage additions are scenario data. A genuinely
new behavior adds an explicit expectation/reply variant under these same owners.
Do not add scenario-specific schedulers, logging, configuration discovery,
runtime branches, plugins, callback scripts or an embedded programming language.
System assertions belong to the harness, not the provider exchange engine.

## Build and use

```sh
cargo build --locked --manifest-path components/model-simulator/Cargo.toml
cargo test --locked --manifest-path components/model-simulator/Cargo.toml
```

Cargo's normal `CARGO_TARGET_DIR` is supported; the repository's `make
print-target-dir` reports the shared cache location. The simulator is deliberately
not added to the production install list. Using the default component-local target:

```sh
components/model-simulator/target/debug/mrc-model-simulator validate \
  --scenario tests/components/model-simulator/fixtures/tool-round-trip.json

components/model-simulator/target/debug/mrc-model-simulator serve \
  --scenario tests/components/model-simulator/fixtures/tool-round-trip.json \
  --evidence /tmp/tool-round-trip-evidence.jsonl \
  --listen 127.0.0.1:8089
```

Only loopback listeners are accepted by the executable. Run beside the runtime
inside the test guest. Default listen is `127.0.0.1:0`; stdout emits a JSON
`listening` record with the allocated `response_url`. A separate JSON terminal
record contains the simulator summary. Existing evidence files are **not
overwritten**. Parent directories must exist. Authorization headers are never
logged, required or validated; use synthetic credentials in isolated test runs,
not real accounts. This does not bypass any client's ordinary Auth contract.

### Existing MRC integration boundary

Turn already accepts an explicit `config.response_url` through its public invoke
contract. The simulator speaks the ordinary provider protocol at that endpoint;
it does not require changes to Turn or simulator detection anywhere in MRC.

Configure a normal runtime profile with
`execution.response_url: "http://127.0.0.1:8089/v1/responses"`, matching the chosen
listen port. Setup → Submit → Run preserves the complete URL and passes it to
every Turn. Omitting the setting retains Turn's default provider address. See
[provider configuration](../setup/README.md#provider-address).

Use isolated synthetic credentials: ordinary Turn sends the selected bearer
credential to the configured address. The simulator must run on the Turn host
(inside the eventual guest); loopback is relative to that host. No simulator
mode, service startup or account provisioning is implied. Full `mrcd`/State/VM
integration is not established by the simulator's provider-boundary tests.

## Scenario version 1

The document has exactly `version: 1`, an identifier `name`, and a nonempty
`exchanges` array. Each exchange has a unique `name`, nonempty `expect` array,
and `reply`. Unsupported fields, duplicate JSON keys and invalid values reject
before opening the listener or evidence file. There is no migration or fallback.

Paths are RFC 6901 JSON pointers relative to the currently selected value:

| `check` | Fields | Meaning |
| --- | --- | --- |
| `equals` | `path`, `value` | Present value equals the JSON value; no type coercion |
| `present` | `path` | Value exists; explicit null counts as present |
| `absent` | `path` | Value does not exist; not the same as null |
| `array_item` | `path`, `matching`, `expect` | Select **exactly one** array item by pointer/value identity fields; apply nested checks |
| `json_string` | `path`, `expect` | Explicitly decode a selected string as strict JSON; apply nested checks |

`matching` is a nonempty object whose keys are pointers relative to each candidate
item. Zero or multiple matching items fail. JSON inside a string is never decoded
implicitly. The empty pointer selects the current root.

Replies are a closed set:

```json
{"kind":"text","text":"Done."}
```

```json
{"kind":"function_call","call_id":"call_37","name":"known_value","arguments":{"key":"answer"},"namespace":"mrc"}
```

`namespace` is optional and has no default; the example selects it as test data.
Function arguments must be a JSON object. Names/call IDs use 1–128 ASCII letters,
digits, `_`, `.` or `-`. Both replies emit ordinary SSE lifecycle events followed
by `response.completed`. Initial delivery is one buffered SSE body: controlled
chunk timing, partial disconnects and injected provider faults are not implemented.
No synthetic usage values are invented.

The included tool-round-trip scenario requests a `known_value` function and then
expects the returned `call_known_37` output string to decode to `{"value":37}`.
**The scenario does not provide that tool.** The harness must supply it through
the client's ordinary tool path. The HTTP service tests supply that result as a
protocol fixture, not proof of actual MRC tool execution.

## Bounds, lifecycle and evidence

- One scenario per process; sequential exchanges, one HTTP/1 request per connection.
- Only `POST /v1/responses`, JSON bodies, `stream:true`; no query parameters.
- Scenario ≤1 MiB; request body ≤16 MiB; HTTP headers/buffer bounded to 32 KiB.
- At most 128 exchanges, 256 total expectations, eight nested expectation levels.
- One deadline per exchange covers accept, body acquisition and response write;
  default 30 seconds, CLI range 1–3600. No timing heuristics about model behavior.
- SIGINT/SIGTERM interrupt the exchange and record incomplete. SIGKILL/crash cannot
  promise a final record. Missing evidence is never proof of completion.
- Exit 0: validation passed, or all scripted exchanges reached local settled writes.
  Exit 1: rejection, incomplete exchange, infrastructure/evidence/delivery failure.
  Exit 2: scenario or CLI configuration rejection. Nonzero does not imply no effects.

Evidence is versioned JSONL, created mode `0600`, with scenario/exchange identity,
monotonic record sequence, expectation mismatch location/reason, prescribed reply,
local write facts and final scenario outcome. Records are synced before advancing.
Partial final lines or absence of `scenario_ended` mean evidence is incomplete.
Evidence failures stop execution and cannot become a successful final result.

Request bodies are omitted by default. `--capture-requests` explicitly includes
complete parsed bodies, including potentially sensitive context, for isolated
test data only. Headers are never captured. A mismatch's expectation index locates
the expected value in the admitted scenario; captured requests supply observed
values when selected. Responses are synthetic scenario data and are logged.

Keep these distinct: expectations matched, response prepared, local write settled,
scenario finished, and **system test passed**. The latter belongs to the harness.
A settled socket write does not prove that the client consumed the response.
Tests for State, Host ordering, tools, orchestration and VM reset remain outside
this simulator. Passing provider fixtures is not real-provider interoperability.

## Optional Turn interoperability check

This check uses explicitly selected existing binaries, synthetic credentials and
a new private temporary evidence directory. It exercises ordinary Turn request
construction, SSE decoding, continuation and a supplied tool-result fixture.
It does **not** execute a tool or test Host, Run, State or the VM installation.
No MRC dependency is added to the simulator build or its default test suite.

```sh
python3 tests/components/model-simulator/turn_interop.py \
  --simulator-bin /absolute/path/to/mrc-model-simulator \
  --turn-bin /absolute/path/to/mrc-turn
```

The tool-result fixture is a structured value at Turn's public input boundary;
Turn, not this harness or the simulator, owns its provider serialization.
