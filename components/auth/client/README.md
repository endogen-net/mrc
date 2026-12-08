# Auth public credential client

`mrc-auth-client` is a small library, not a second Auth implementation or daemon.
It invokes the explicit Auth `credentials` endpoint for a fixed account, validates
the private product and preserves correlated native reports. Refresh, storage,
locking, account selection and login remain with Auth.

Run uses it before each Turn; Turn optionally uses the same client when its
snapshot expires during an eligible provider retry wait. Private byte buffers are
zeroized and bounded by Auth's declared response limit. Invocation owns the shared
process exchange and diagnostic observation; this library adds no transport retry.
Raw stdout/credential products are not attached to reports, State or history.

See [communication boundaries](../../../docs/communication.md#transient-credential-renewal-at-a-retry-boundary)
and [Run credential selection](../../run/README.md#credentials-during-a-run).
