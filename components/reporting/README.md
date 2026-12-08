# mrc-reporting

Common first-hand stderr writer for the approved Error Architecture.
It depends on Wire and small encoding/system libraries, never on an archive,
Output, State or Artifact. Its caller explicitly supplies trusted correlation
and non-secret owner facts. The process instance UUID exists independently of
any diagnostic publisher.

`Reporter::context` creates a reporting context. `Context::header` builds a
report; set terminal outcome only for a terminal error. Declare attachments
before `Context::emit`, then open each declared attachment through the returned
writer. `EvidenceWriter::finish` explicitly records source coverage and the
hash of exactly emitted bytes. Dropping an attachment does not invent an end.

Known-secret byte redaction is an explicit producer operation, not a generic
archive sanitizer. It does not discover arbitrary encoded secrets.

Run `cargo test --locked --manifest-path components/reporting/Cargo.toml` from the suite
root. The `failed_attempts` example is synthetic acceptance input.

The optional `sqlite` feature preserves the currently executing statement,
actual typed positional bindings, native error and row-conversion failure. It
returns owned facts to a store; it emits no reports and changes no transactions,
locks, retries or cleanup policies. It retains no earlier successful statements.
State, Goal, Policy, Understanding and Error use this common adapter. Error
excludes stored evidence payload values from its own storage-error reports.

`native_facts` and `io_facts` preserve native source chains; owners must select
credential-safe representations before using them. Auth retains decoder
positions and recognized error variants without copying credential input.

Run the SQLite adapter tests with `cargo test --locked --all-features` in this
package.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
