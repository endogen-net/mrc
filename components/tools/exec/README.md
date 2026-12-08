# mrc-tool-exec

## What it is

An independently installable one-shot Linux shell tool. It executes `/bin/sh -c` with the host user’s privileges.

## What it consists of

Tool argument contracts, shell/process-group lifetime, bounded byte capture and optional raw output recording, and a structured executable adapter.

## What it produces

A correlated tool response with exit/signal status, process settlement, bounded stdout/stderr excerpts, and optional raw-file retention metadata. Excerpts use `encoding: "utf-8"` with direct JSON text when their bytes are valid UTF-8, otherwise `encoding: "base64"` for lossless transport. This includes base64 for a byte-limited excerpt ending inside a UTF-8 character; no bytes are dropped or replaced. Empty excerpts are UTF-8. Byte limits, truncation, and raw retained files are unchanged. The serialized response bound is 16 MiB to accommodate JSON escaping of two maximum-size excerpts. Protocol completion does not mean shell success; inspect `command_success`. Interrupted capture preserves explicit partial evidence.

## Reference

### Install

Requires a Rust toolchain supporting edition 2024. Platform: Linux.
From this component directory:

```sh
cargo build --release --locked
cargo install --path . --locked
```

Build: `target/release/mrc-tool-exec`. Install: normally `$HOME/.cargo/bin/mrc-tool-exec`.
Keep the repository's protocol-only packages available for source builds.
Tests: `cargo test --locked`.

### Commands

```sh
mrc-tool-exec describe --json
mrc-tool-exec invoke < request.json
```

`describe --json` advertises the component contract. The `describe_tools`
operation returns the model-facing tool definition. `invoke` reads one bounded
newline-terminated component request without waiting for EOF and returns one
correlated JSON response. Inspect `command_success`,
not just protocol completion.

### Configuration

- Request: `protocol: "mrc-component"`, `version: 1`, `operation: "exec"`,
  `input`, `config`, optional request_id, output_targets and result_delivery.
- Required arguments: `command`, existing absolute `cwd`, `timeout_seconds`
  (1–3600), `max_output_bytes` (1–1,048,576 per stdout/stderr excerpt).
- Optional host `config.capture_directory`: existing absolute directory for raw output;
  omitted/null means no recording.
- Optional outer output_targets selects receiving endpoints by kind/component.
- The previous request envelope, EOF framing and obsolete transport fields are rejected.
- Responses use `protocol`, `version`, `status`, optional `request_id`, `result`
  and structured `error`. Unknown required settlement reports `failed` with
  `settlement: "uncertain"`. Delivered replies exit 0; session failures exit 1.
  Nonzero shell exits remain completed tool operations with `command_success: false`.
  `process_settled` requires confirmed cleanup and leader reaping; external effects
  are not undone. Partial recording setup identifies actually created files.
- Runs `/bin/sh -c` under host privileges; no sandbox, approval system or retries.

Responses are bounded to 4,194,304 serialized JSON bytes excluding the newline.
Discovery advertises operation-specific response schemas and this limit.
Overflow returns `response_limit` with explicit incomplete-result metadata;
uncertain settlement remains failed. No output recovery is implied by omitted
payloads, and recording is never enabled implicitly.

`config.default_cwd` supplies an absolute executor-host working directory when
`input.cwd` is omitted. A supplied cwd must be valid; it never falls back. Neither
the caller cwd nor a goal filesystem association implicitly selects this value.

Operation diagnostics are included in the product's `result.error`, with
`operation_status` and any tool-owned `settlement` on incomplete operations.
Missing host directories are operation results, not request-shape rejections.
Execute/Run deliver these results to the model without terminating the interaction.
Invalid arguments/configuration inside a valid common envelope return a
correlated incomplete failure product and a known `rejected` terminal report
(exit 2), without starting the shell. Execute/Run can deliver that ordinary
failure to the model. A malformed common envelope remains an uncorrelated
executable rejection with no product; extracted IDs or output routes are not trusted.

## Public shell activity

Selected `data` surface `shell.execution` reports `launch_attempted` with the
exact `/bin/sh -c` script and admitted effective cwd, `started` only after spawn,
`launch_failed` for spawn failure, and `completed` with available operation/exit/
settlement facts. `completed.elapsed_ms` measures monotonic elapsed milliseconds from
spawn through observed process settlement (including termination cleanup), before subsequent
output draining and result delivery. It is null when launch or settlement is not established.
Every event carries the propagated tool request ID. Pre-launch
errors do not invent start or exit information. This opt-in public surface is
separate from restricted diagnostic observations and never includes environment,
configuration, or stdout/stderr bodies. Commands can contain secrets; protect
selected receivers. See [Output](../../output/README.md).

Any ordinary output target can request these facts; no receiver/Broker-specific
transport or selection option is needed. For example, command/cwd facts only:

```json
{
  "id": "shell-watch",
  "socket_path": "/absolute/private/shell-watch.sock",
  "select": {
    "kinds": ["data"],
    "components": ["mrc-tool-exec"],
    "surfaces": ["shell.execution"],
    "fields": ["/event", "/request_id", "/command", "/cwd", "/shell"]
  }
}
```

An omitted `fields` list selects the whole shell-activity payload, including
settlement facts, still without command output. Scope (`all`, goal, activity)
belongs to the Host registration, independently of this target selection.

Error reporting and retention: [common architecture](../../../docs/error-architecture.md).

### Selected live command output

An Output target selecting component `mrc-tool-exec`, kind `data`, surface
`shell.output` enables live publication of command stdout/stderr pipe portions.
No live publisher or pipe-chunk buffer is created without a matching selection.
This is independent of `shell.execution` lifecycle events. For example:

```json
{"components":["mrc-tool-exec"],"kinds":["data"],"surfaces":["shell.output"]}
```

Exec defaults to **sampled** publication. For each pipe it sends the first three
lines/portions immediately, then at most one recent portion per two seconds of
continued output, and up to three remaining portions at finish. Portions are
capped at 1024 bytes so newline-free output cannot grow the sample buffer.
The final contiguous tail is batched into one event of at most 3072 content bytes.
A short incomplete line waits for more bytes or pipe completion. This is mechanical
sampling of original bytes, not semantic interpretation or warning detection.

Set the Exec tool entry's trusted configuration to `"shell_output": "full"` to
publish all pipe portions instead, or explicitly use `"sampled"` for the default:

```json
{"shell_output":"full"}
```

This is a tool `config` field, not a model argument or a CLI display setting.
Without a target selecting `shell.output`, neither mode starts a live publisher,
sampling state, or timer task. Sampling is synchronous in the existing pipe drain;
there is no background sampling task, file monitoring, or additional transport.

Wire's `tool_exec::ShellOutput` defines `chunk` events (request ID, stream,
original byte offset, encoding, data), `omitted` events (original offset, byte
count, newline count deliberately omitted from live diagnostics), and `end`
events (observed byte total, EOF fact). Newline counts count actual `\n` bytes,
not guessed lines in binary or partial output. Receivers can distinguish intentional
omission from transport discontinuities. Valid UTF-8 is text; other bytes use
base64. Full mode holds incomplete UTF-8 suffixes for the next read; sampled
mode avoids splitting valid UTF-8 at portion boundaries. Child buffering is not
controlled. Ordering is per pipe, not across stdout and stderr.

The existing bounded Output publisher delivers best-effort, without waiting on
receivers in the pipe drain. Offsets and final totals allow receivers to notice
missing portions; an absent final event cannot establish complete delivery.
Live delivery is not evidence retention and does not affect command settlement,
final excerpts, or optional raw capture files. Output redirected to files is not
watched or tailed. These are command-output facts, not Error reports or extra
model-conversation messages. Selecting this surface exposes command output to
the selected receivers.
