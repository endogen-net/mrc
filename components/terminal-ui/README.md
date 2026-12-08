# mrc-terminal-ui

Shared terminal presentation and editing library, with no profile, authentication, storage
or runtime business logic.

`src/setup/` provides styling, width-aware rows and wrapping, menu navigation,
text entry, and alternate-screen lifetime/terminal handoff. `mrc-setup` uses
these primitives; application actions remain in setup. Long reports use `less`.
Standalone Goal and Setup settings use these controls. Application-specific actions remain in
its event loop, not in this library.

`src/editor.rs` provides a renderer-independent prompt editing core. Ordinary
Unicode characters and paste payloads are distinct editing units. Movement and
deletion cross/remove a paste in one step; display projection replaces each
paste with `[+N lines]` and returns a display-byte cursor offset. Expansion
returns the original payload, never the label. The caller supplies the byte
limit and sanitization policy. Empty pastes do nothing; CRLF/CR normalize to LF.
The core does not persist drafts or interpret commands.

`editor::Editor::word_before_cursor` exposes only an eligible typed ASCII word
ending at the cursor (minimum two letters), not text inside atomic paste
payloads or mid-word positions. It supports local prompt completion while the
caller owns vocabulary loading, matching and insertion-limit policy.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
