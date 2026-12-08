# mrc-output

Transport-only library for universal selected socket output. Wire owns contracts
and pure selection; components own public values and emission points. All runtime
publishers use this implementation. It contains no domain or interface policy.

`Publisher::emit` publishes a kind's generic surface; `emit_surface` publishes a
named event. `emit_state` suppresses identical selected snapshots and replaces an
older queued snapshot of the same kind/surface. It adds no timer or delay.
Workers are bounded, owned and joined. Publication is best effort, with no spool,
operation replay, persistent state or cross-component supervision.

Ordered events use a per-destination FIFO bounded by the existing byte budget
(`MAX_RECORD + 64 KiB`), not a fixed record count. Small provider text bursts
must not lose fragments merely because four records are already queued. Only
explicit `emit_state` snapshots may replace queued records. This is still live
best-effort transport, not a delivery acknowledgement or a lossless spool.

Actual capacity, encoding, worker-start, connect, send and shutdown-drain loss
emits a nonterminal `output_delivery_degraded` observation through ordinary
Reporting, with trace, emitter instance, destination ID, stage and safe native
I/O facts. It contains no answer text or socket/SSH configuration and never
recurses through the congested Output transport. Repeated loss is suppressed
until a successful send catches up with the destination queue. Reporting a lost
observer record does not change the domain outcome or authorize replay.

Workers keep the existing 200 ms send budget. Closing a publisher also establishes
one shared 200 ms drain deadline per destination, rather than allowing every
queued record a new shutdown budget. A stalled observer therefore cannot hold
process exit indefinitely as queue depth grows; unfinished delivery is reported.

Build/test: `cargo test --locked --manifest-path components/output/Cargo.toml`.
Source builds require `../wire`. See the [Wire output contract](../wire/src/output.rs) for frame types and selections, and [communication](../../docs/communication.md) for receiver lifetime.


Prepared targets may carry `producer_sockets`, a bounded emitter-name to Unix-path
map. The common publisher chooses its own emitter's address, or the default
`socket_path` when no override exists. Receiver identity, target ID and selections
are unchanged. This transport-only mapping adds no SSH logic to components:
Broker allocates/owns tunnels and Submit prepares the mapping from runtime
`output_locations`. One emitter publishes to only one address per target.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
