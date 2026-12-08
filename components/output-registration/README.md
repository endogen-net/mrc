# mrc-output-registration

Concrete async Host control for receiver owners, used by Broker.
Wire owns protocol shapes. Host owns live eligibility and admission checks.

`Presence` retains one dedicated Unix connection and its acknowledged owner token.
One connection covers many registrations. EOF, connection error or owner drop withdraws
the owned set; there are no heartbeat messages, renewals, TTLs or expiry timers.
The connection carries only acquisition and its acknowledgement; subsequent controls
use bounded one-shot RPCs. Graceful shutdown calls `release` before removing receivers.
Release closes presence even on error or cancellation.

Callers own complete desired declarations and reconnect/reconciliation scheduling.
`maintain` checks the local descriptor (no traffic while connected), establishes fresh
presence after disconnect, and clears acknowledgement state. Callers then re-advertise
all desired declarations. Identical acknowledged declarations under the same connection
are cached, so periodic reconciliation sends no keepalive or repeated register RPCs.
Explicit repair uses `invalidate` before re-registering a socket.

An ambiguous registration result or cancelled registration closes the owner connection,
withdrawing unknown generations rather than leaving them alive through other specs.
Only a definite `presence_lost` reply permits one registration retry. This library never
retries submissions. Generation references fence unregister operations against replacements.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
