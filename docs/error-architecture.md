# Error reporting, observation and retention

An investigation should be able to start with an error reference and recover the facts seen at the failure. Reconstructing a cause from a terminal transcript can lose the original error, confuse successive attempts, or mistake a local transport failure for a remote rejection.

## Who knows what happened

| Owner | Evidence it supplies |
| --- | --- |
| Operation owner | The attempted operation, native cause, safe context, established effects and any uncertainty about those effects. |
| Immediate caller or supervisor | What it observed at its dependency boundary, including spawn, transfer, product validation, wait and cleanup failures. |
| Reporting and Invocation | Common report encoding and identity, original stderr bytes observed at the boundary, and the relationship between observations and owner reports. |
| Error | Optional durable storage, acknowledgement, indexing and incremental retrieval of received evidence. |
| Output and clients | Selected live explanations, including report references a reader can use to retrieve evidence. |

Producing a report must work with retention disabled. This keeps a failing component independent of the archive and allows its caller to observe failures that happen before a product exists. Once retention is explicitly required, inability to establish durable delivery is itself a reportable failure. The observer preserves the original cause and the confirmed extent of retention. [Reporting](../components/reporting/README.md), [Invocation](../components/invocation/README.md) and [Error](../components/error/README.md) describe the respective interfaces.

## Coverage and causes

Keep three facts separate: what the source observed, what reached the immediate reader, and what storage acknowledged. A fully retained report can describe a partial provider frame. A child killed before it reports can leave only earlier stderr and the supervisor's termination evidence. An observer preserves malformed or partial input as evidence of the reporting failure.

A shared trace identifies related work. An explicit cause or observation reference identifies a relationship between failures. A producer reports an original error once at its boundary. A caller adds its own boundary facts and links the cause. A cleanup failure can coexist with the original error, and a failed attempt can be worth retaining even if a later attempt succeeds.

## Outcomes and live display

A report about one failed attempt does not determine the outcome of an enclosing interaction. A process can settle its required exchange while the provider declines a request. A lost reply can leave an external effect uncertain even after the local process exits. Preserve those distinctions when displaying a result or deciding whether work can be retried.

Diagnostic recording and continuation are separate decisions. Recoverable errors
and protocol anomalies must remain inspectable even if the enclosing work
succeeds. The owner records its evidence and handling decision through the same
Reporting/Error path, with nonterminal disposition where appropriate. Reporting
an anomaly does not itself require stopping work, and recording an unfamiliar
event does not by itself establish that replay is safe.

Live diagnostics and report references can be selected independently of the retained evidence. Losing a viewer does not erase a stored report. Credentials and private request bodies do not belong in generic evidence. An owner that removes sensitive bytes identifies the transformation and describes the scope of its observation. For provider attempts see [Turn](../components/turn/README.md#causal-troubleshooting-evidence). For report shapes and validation see [Wire](../components/wire/README.md).

## Ordinary service installation

Witch provisions the ordinary environment. For an archive-enabled installation,
start Error before its producers. Launch each independent Host, Broker and Gate
through the installed observer, retaining its original service arguments. For
example, a Host launch command takes this form:

```sh
mrc-observe --error-socket "$error_socket" -- mrcd --socket "$host_socket"
```

The wrapper both observes the service's own stderr and supplies a local retention
selection for its child boundaries. Use the address reachable from the service's
machine. Run Error itself outside that wrapper. The Submit profile's
`error_socket` still selects retention for its prepared runtime. Select
`resources.cli.error_socket` separately for the operator Mailbox owned by an
interactive CLI. Existing `MRC_ERROR_SOCKET` or upstream selection on that CLI
takes precedence. An environment that only declares an Error service address can
keep the CLI archive disabled. Changed launch commands take effect on service restart.
