# Communication and output

MRC allows an interactive client, a monitor and other consumers to observe the same activity independently. A client may disconnect while work continues. Those requirements put process supervision, output selection and receiver lifetime under different owners.

## Transient credential renewal at a retry boundary

Run selects an Auth account and obtains a private credential snapshot before each
Turn. A Turn may outlive that snapshot while honoring provider backoff. Therefore
Run also hands the exact source to Turn as transient invocation configuration;
the prepared provider body never contains it. Turn rechecks expiry only at the
boundary of a dispatch already permitted by its existing retry policy, after the
full wait. If needed, it calls Auth's ordinary `credentials` operation for that
same account. Auth alone coordinates refresh and storage. Fixed-snapshot callers
remain independent of Auth and fail with `credentials_expired` if they expire.

This boundary is deliberately inside Turn, rather than a new Run-level retry of
the Turn: restarting a Turn would lose attempt identity, elapsed deadline and
provider/replay evidence, and could repeat already completed tool work. Renewal
does not change the prepared body, request fingerprint, pending attempt or safety
decision, and never derives permission from 401/403, output or uncertainty.
Cancellation or the original deadline during acquisition leaves that HTTP attempt
unsent and awaits bounded child cleanup. Failure keeps native Auth links and
structural `next_attempt`/`dispatch_started` facts through Reporting/Error.

Auth's small public client (`auth/client/`) owns response/correlation checks and
uses the common Invocation exchange extracted from Run, not Auth's storage/login
implementation. This keeps standalone Turn usable with no Auth executable and
avoids copying a transport, parser or refresh algorithm. The source endpoint and
paths are interpreted on the Turn host, including explicit SSH configuration;
deployment must make them usable there. No path/endpoint fallback is inferred.
The source and credential products remain outside provider input, public output,
State/conversation history and result evidence. Recovery observations contain only
timing, correlation and safe request/attempt identity, never credential bytes.

## Submission and delivery

The client selects the work to submit and the output it wants to receive. [Host](../components/host/README.md) owns admission and session ordering. It composes the applicable registered output targets at dispatch. Producers receive those selections and send records directly to the selected sockets through [Output](../components/output/README.md). This lets a new receiver or component-defined surface participate without a change to Host.

A caller that needs a dependency's product consumes the correlated reply through the invocation contract. Selected live output serves observers and can be lost. An observer's disconnection cannot turn a completed dependency exchange into a failure. An on-screen final message alone cannot establish that a required product was delivered or a child was reaped.

## Receiver lifetime

A [Broker](../components/broker/README.md) receiver definition expresses the operator's continuing intent to receive certain output. An attachment describes a consumer connected now. Broker can advertise the receiver to Host on the client's behalf. Detaching the client leaves the receiver definition available for the next attachment. Age and silence alone cannot identify an obsolete definition. Explicit deletion retires it.

An ordinary live attachment sees the output available to that attachment. History, explicitly selected collection, and acknowledged streams have their own retention and retrieval contracts. A consumer needing one of those guarantees must select it. Components can also publish to an explicitly registered receiver that supplies its own listener.

## Correlation and settlement

Records retain their producer and activity identity. Framing preserves records from an individual producer connection. Consumers must account for independent connections and process lifetimes when interpreting arrival order. The [Wire output types](../components/wire/src/output.rs) define selections and records. The [publisher](../components/output/README.md) and [Broker](../components/broker/README.md) describe delivery behavior.

Host admission, Mailbox acceptance, consumption by an exact instance, an owner-produced reply and process settlement each answer a different question. A lost acknowledgement can leave effects uncertain. Recovery uses the owning component's inspectable state. Disconnection, missing output and a local SSH exit alone do not authorize replay. [Mailbox](../components/mailbox/README.md) and [Invocation](../components/invocation/README.md) describe those boundaries.

## Live ownership versus historical uncertainty

Host orders current supervised owners and children, not historical diagnostic
uncertainty. A locally settled owner releases its lane even when earlier effects
remain unknown. Restart preserves session identities and duplicate-admission
receipts, but does not restore old active/waiting invocations as live work or
replay them. This avoids turning a stopped interaction into a permanent ordering
gate; it is not a claim that remote effects have stopped or that retry is safe.
Queue/Flow recovery and State recording keep their own contracts. See
[Host scheduling](../components/host/README.md#per-session-unit-scheduling).

CLI refreshes that ownership before deciding whether plain input is a new prompt
or steering for an exact interaction. Service startup separately uses
[Invocation's guarded socket recovery](../components/invocation/README.md#owned-unix-listener-recovery),
so stale filesystem entries are not confused with live service ownership.
