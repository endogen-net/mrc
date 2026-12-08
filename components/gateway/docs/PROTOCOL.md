# Gateway: authentication v2, persistent session transport v2

User configuration: **IP address, port and shared key phrase only**. No profile,
certificate, token field or manually verified fingerprint.

Transport: TLS 1.3 with bounded LF-delimited JSON frames. Authentication is
performed once per network connection. Subsequent native requests and pushed
output are multiplexed under the [persistent-session contract](PERSISTENT-SESSION.md).
The former one-shot route transport is no longer supported.

## Authentication before requests

TLS has a fresh self-signed server identity generated in memory at Gateway startup.
The client need not validate a PKI chain, DNS name or imported certificate, but must
verify the TLS handshake signature normally. Treat that connection as **provisional**:
no Goal access, requests, observation, application credentials or success indication
until OPAQUE authenticates the peer. Never install a general-purpose insecure TLS
mode or fall back to a plain password, plaintext, v1 or unbound OPAQUE.

OPAQUE uses RFC 9807 through pinned `opaque-ke` 4.0.1. The fixed suite is:

- OPRF: ristretto255-SHA512 (RFC 9497); AKE: TripleDH with Ristretto255.
- Hash, HKDF and HMAC: SHA-512, as selected by that OPAQUE suite.
- KSF: Argon2id v0x13, memory 19456 KiB, iterations 2, parallelism 1, output 64
  bytes, salt sixteen zero bytes (the `opaque-ke` Argon2 adapter; its input is the
  OPRF result, not the raw phrase). These parameters are not negotiated.
- Client identity and server credential identifier: UTF-8 `mrc-gateway/2/client`.
- Server identity: UTF-8 `mrc-gateway/2/server`.
- Phrase bytes: exact UTF-8, no normalization/trimming. Gateway's private file
  permits one trailing LF/CRLF, removed before registration. Minimum 16, maximum
  1024 bytes, no Unicode control characters. Use a strong unique random phrase.

Gateway performs registration **locally**, at startup, using that phrase and fresh
random `ServerSetup`. Registration uses the same identities and Argon2 parameters
as login. No enrollment API, username, registration exchange or persisted client
identity is required. New setup/certificate values on restart do not require any
client setting to change, provided the phrase stays the same.

Bind the OPAQUE login to TLS using RFC 9266 `tls-exporter`: export exactly 32 bytes
with ASCII label `EXPORTER-Channel-Binding` and an empty context. OPAQUE's `context`
is the concatenation of these exact bytes:

```text
UTF8("mrc-gateway/2/opaque-ristretto255-sha512-argon2id-v1") || 0x00 || tls_exporter_32
```

Supply that context to `ServerLogin::start`, `ServerLogin::finish` and
`ClientLogin::finish`; supply the fixed identities to all registration/login finish
operations. **Without the exporter binding, a TLS-terminating attacker could relay
OPAQUE and then access the authenticated connection.** If the client TLS provider
cannot export keying material, this protocol is unsupported there: use a provider
that can, never omit the binding. The SSH tunnel is a byte relay and needs no change.

Authentication messages are JSON LF frames of at most 4096 bytes **including LF**.
The entire exchange, including writes, has one 10-second deadline after TLS.
Opaque message fields use RFC 4648 standard padded base64 of the library's binary
serialization, not JSON-serialized cryptographic objects. Parsing is strict, with
exact binary lengths of 96 bytes (KE1), 320 bytes (KE2) and 64 bytes (KE3), and
no duplicate keys or extra fields. The fixed suite string is
`opaque-ristretto255-sha512-argon2id-v1`.

1. Client generates OPAQUE `CredentialRequest` (KE1), using fresh secure randomness:

```json
{"protocol":"mrc-gateway","version":2,"suite":"opaque-ristretto255-sha512-argon2id-v1","ke1":"BASE64_CREDENTIAL_REQUEST"}
```

2. Gateway returns OPAQUE `CredentialResponse` (KE2):

```json
{"protocol":"mrc-gateway","version":2,"suite":"opaque-ristretto255-sha512-argon2id-v1","ke2":"BASE64_CREDENTIAL_RESPONSE"}
```

3. Client validates the protocol/version/suite and finishes OPAQUE with its phrase,
   TLS exporter context, identities and Argon2 parameters. This authenticates the
   server. Wrong phrase, modified KE2 or mismatched TLS context must abort without
   sending an application request. Send the resulting `CredentialFinalization`:

```json
{"ke3":"BASE64_CREDENTIAL_FINALIZATION"}
```

4. Gateway verifies KE3 before admitting an authenticated client or returning:

```json
{"type":"welcome","protocol":"mrc-gateway","version":2,"epoch":"GATEWAY_UUID","transport":"mrc-session","transport_version":2,"max_frame":41943040}
```

Only then use the route protocol below. TLS protects subsequent records;
OPAQUE session keys are not used to invent a second application cipher. Early data,
TLS session resumption and TLS 1.2 are disabled. Every connection authenticates
freshly. Failure closes only that connection before any backend access. No automatic
password retry. Submission recovery follows PERSISTENT-SESSION.md. Weak phrases remain vulnerable to online guesses.

`src/auth_tests.rs` supplies an executable Rust client reference, including TLS
signature checking, exporter derivation and both OPAQUE client messages. This is
not a shipped phone client. It tests wrong phrases, replay and a TLS-terminating
relay with two different exporter values. Library audit history is not an audit
of this Gateway integration; independent security/interoperability review remains.
`tests/auth-v2.json` is a deterministic, test-only interoperability vector checked
by the Rust test. Its phrase, randomness and key material are not deployment secrets.

## Authenticated session protocol

The authoritative framing, operations, timeouts, output registration, reconnect
and compatibility rules are in [PERSISTENT-SESSION.md](PERSISTENT-SESSION.md).
There is no per-request route-open handshake. A native service's one-shot EOF
ends only that call; a quiet Broker stream remains attached indefinitely while
transport heartbeats continue. Old `mrc-json-lines` clients must be upgraded.
