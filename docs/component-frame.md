# Component ownership

MRC lets an operator choose where model interaction, tool execution and retained history take place. For example, a tool can run on a remote host while the interaction history stays on the operator's machine. This is why the components take explicit resource and endpoint selections and can be composed independently.

## Resources and Goals

The component that creates a resource owns its identity and lifecycle. A [Goal](../components/goal/README.md) can associate a Host session, a State history scope and one or more Queue collections. Keeping these as references lets a client organize work without making every lower component depend on Goal. Removing an association does not cancel a process or delete the referenced store.

[Setup](../components/setup/README.md) resolves runtime and tool profiles. [Submit](../components/submit/README.md) combines the selected runtime, Goal or explicit scope, account and optional Context into a prepared invocation. A runtime selects its tool profiles. Goal instructions and locations enter the provider's instructions lane. Locations remain structured data so execution can independently select a working directory. A component receiving a prepared invocation can work without access to the user's Goal registry.

## Scheduling, storage and execution

[Host](../components/host/README.md) owns session ordering, process lifetime and Queue draining. [Queue](../components/queue/README.md) owns durable collections, item revisions, reservations and retained in-flight packages. Host enables storage through an explicit Queue database binding. Keeping scheduling separate allows a client to inspect a retained package after interruption without starting or replaying it.

[Mailbox](../components/mailbox/README.md) owns live delivery, consumption acknowledgements and owner responses. Host can own the Mailbox child process while using its public interface for these operations. A live command is addressed to an exact instance because its meaning and effects depend on that instance's state. A command bound to an instance that exits cannot be silently redirected to its successor.

[Run](../components/run/README.md) sequences the interaction. [Turn](../components/turn/README.md) owns the provider exchange and its retry decisions. [Execute](../components/execute/README.md) routes model-requested tools. Host can supervise any of these processes without deciding whether a model answer was useful or an external action should run again. A client can detach while hosted work continues.

## Contracts and placement

[Wire](../components/wire/README.md) defines shared types, framing, structural validation and schema projections. Owners interpret their own operations, validate domain constraints and report effects. Clients can discover owner commands and present them without maintaining an independent command catalogue. The [Invocation library](../components/invocation/README.md) provides local and SSH transport. Each caller still owns its dependency's required product and the meaning of an incomplete exchange.

A path is interpreted on the host that uses it. Equal path strings on two hosts do not establish a shared file or database. Submit therefore checks the placement of Context, Run and State before admitting scoped recording. The [Submit README](../components/submit/README.md) gives the supported combinations.

[Communication](communication.md) explains how work and output reach different participants. [Error reporting](error-architecture.md) describes who can establish a cause, an observed effect or a durable record.
