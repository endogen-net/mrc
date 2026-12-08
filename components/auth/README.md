# mrc-auth

## Login methods and operation defaults

Auth owns both login methods, all credentials/refresh, and two independent defaults.
There is no account-data routing through Goal, Run, Turn, or mrcd.

| Method | Acquisition | Intended use |
|---|---|---|
| `dynamic` (existing default method) | MRC dynamic client registration; public API resource and direct-use scopes | Existing model interaction, unchanged |
| `codex` (optional, experimental) | Fresh authorization-code/PKCE login using the fixed Codex public client registration, `/oauth/authorize` and `/oauth/token`; `openid profile email offline_access`, no explicit resource | ChatGPT quota queries; live compatibility for a fresh MRC login remains unverified |

### Pinned protocol reference and deliberate differences

Inspected upstream Git revision **`61469096fe086ccdbe87c06f9efc4ee59a4b51fe`**:

- [Browser OAuth](https://github.com/openai/codex/blob/61469096fe086ccdbe87c06f9efc4ee59a4b51fe/codex-rs/login/src/server.rs)
- [Backend authentication and quota](https://github.com/openai/codex/blob/61469096fe086ccdbe87c06f9efc4ee59a4b51fe/codex-rs/backend-client/src/client.rs)

That identifier is a **Git commit**, not an OAuth scope or grant. At this revision,
the browser flow requests `openid profile email offline_access api.connectors.read
api.connectors.invoke`. MRC deliberately requests only `openid profile email
offline_access`: connector operations are out of scope. This reduced request is
an explicit experimental choice, not a claim of exact parity or verified quota
access. MRC also uses `originator=mrc`, adds an OIDC nonce and validates the signed
ID token against issuer/audience/nonce using existing Auth validation. It does not
copy Codex's browser UI, API-key token exchange, connector flow, proxy fallback,
or inference client. It retains authorization-code PKCE, state, exact callback
matching, `/oauth/authorize`, `/oauth/token`, and **no resource parameter** for the
Codex-compatible method. `id_token_add_organizations=true` and
`codex_cli_simplified_flow=true` are explicit authorization parameters.
The dynamic method's resource is neither sent nor reported as the Codex resource.
Quota's optional `ChatGPT-Account-Id` is read from the previously validated token's
provider account claim, never from MRC's local account ID, email, or subject.
Structured account results identify both the selected local profile and the
provider routing identity when available; provider payloads remain unmodified.

The optional method is a native Auth implementation, not a dependency on another
application, credential import, or an assertion that MRC owns the Codex registration.
Provider support for independent MRC use of that registration is unestablished.
Both methods validate OIDC identity and PKCE/state; reauthorization and refresh use
the saved method. An explicitly conflicting reauthorization method is rejected.
A successful login creates a separate local account and selects **neither** default.
Old account records without a method load as `dynamic`; the old `default_account`
remains the model default. The new `account_data_default` starts unset. No credential
migration or login is performed by reading an old store. New fields are additive;
older Auth binaries may reject a store written by this version.

```sh
mrc-auth login --method dynamic       # existing login, also the default when omitted
mrc-auth login --method codex         # user-initiated experimental login
mrc-auth default-account              # read model default (existing behavior)
mrc-auth default-account --domain account
mrc-auth default-account --domain account ACCOUNT_ID
mrc-auth default-account --domain account --clear
```

The Codex-compatible callback defaults to `http://localhost:1455/auth/callback`;
port conflicts fail explicitly (no takeover). Manual callback paste is also available.
Setup's Authentication screen exposes method selection and both default selectors.

Machine operations `default_get`/`default_set` retain model-default semantics.
`account_default_get`/`account_default_set` use the same public default result/input
shapes for account data. A null `default_account` clears the respective default.
`account_query` accepts an optional `account_id`: explicit ID wins, otherwise Auth
resolves the account-data default. If unset, `account_default_missing` is returned;
there is no fallback to the model default or Goal account. Model submission selection
is unchanged: submission override → Goal account → model default.

For `codex` profiles, the `usage` query performs a bounded read-only
`GET https://chatgpt.com/backend-api/wham/usage`, using Auth-managed bearer credentials
and the provider account routing claim from the previously validated ID token when
available. Existing structured results retain HTTP rejection status and provider
payload, including `401 / no_matching_rule / rejected_by_access_enforcement`.
A quota 401 does not clear credentials, force login, or cause an automatic retry.
Identity remains independent local metadata. Other remote operations and dynamic
profile quota remain **not implemented for this authentication grant; provider
compatibility unverified**. Unknown/null/missing provider values remain unchanged.
The CLI identifies the account-data profile and presents the returned quota windows;
they must not be assumed to be MRC's inference allowance.

Verification is local/fixture-only. Fresh OpenAI login and quota compatibility are
left to an explicit user test; no live registration is part of implementation tests.

## What it is

An independently installable authentication tool for OpenAI’s **Sign in with ChatGPT** dynamic-registration flow. It owns accounts and credentials, not model execution.

## What it consists of

Authorization and loopback callback handling, identity validation, protected credential storage, coordinated refresh, and terminal/structured command adapters.

## What it produces

Login/status/logout results and, for trusted callers, a versioned credential response on privately captured stdout. Uncertain refresh or revocation is reported explicitly; it is not treated as success.

## Reference

### Install

Requires a Rust toolchain supporting edition 2024. Platform: Unix (Linux/macOS).
From this component directory:

```sh
cargo build --release --locked
cargo install --path . --locked
```

Build: `target/release/mrc-auth`. Install: normally `$HOME/.cargo/bin/mrc-auth`.
Keep the repository's protocol-only packages available for source builds.
Tests: `cargo test --locked`.

Client setup integration checks use synthetic Auth executables:

```sh
cargo test --locked --manifest-path components/setup/Cargo.toml --test setup
```

They do not use saved user credentials or contact a provider. Auth's
controlled-provider tests separately check rotating refresh,
durable publication before credential return and interrupted rotation; its PTY
test checks hidden paste and terminal restoration.

### Commands

```sh
mrc-auth describe --json
mrc-auth login [--account <id>] [--port <port>] [--enable-plan]
mrc-auth status
mrc-auth check <id>
mrc-auth logout <id>
mrc-auth invoke  # one newline-terminated machine request on stdin
```

Run login in your own private interactive terminal. The machine `credentials` operation is for trusted
callers only: capture its stdout privately; never print tokens or expose it as a model tool.

The small [Auth client library](client/README.md) is shared by Run's per-Turn
acquisition and Turn's optional pre-dispatch expiry renewal. It invokes this same
operation for the fixed selected account; it contains no refresh or storage logic.

For example (capture credential stdout privately):

```json
{"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"credentials","input":{"account_id":"<id>"},"config":{}}
```

`invoke` starts after the newline without waiting for EOF, with a 65,536-byte
request limit excluding newline. Machine operations are `status`, `check`,
`credentials`, `logout` and `rename`. `rename` takes `input.account_id` and
`input.name` (a nonblank display name up to 128 UTF-8 bytes without control
characters, or null to clear it). Names are Auth-owned setup display metadata,
never runtime identifiers; reauthorization preserves them. In `mrc-setup`,
open a profile → Name profile. Account-bearing operations require an exact
`input.account_id`; `status` accepts empty `input`. Machine configuration uses
an absolute `config.directory`, and optional outer output_targets. CLI configuration flags are rejected for `invoke`.
Malformed, incomplete or oversized requests are rejected with a structured
`mrc-message/2` terminal report and no stdout product. Completed stdout uses the
common product-only `mrc-component` envelope. Generic exits are 0 for successful
production and delivery, 1 for production failure, 2 for rejection, and 3 for
required product/record delivery failure. Unknown refresh, publication or
revocation settlement is reported as failed with `settlement:"uncertain"`, never
confirmed cancellation or a successful failure envelope.

Common output_targets selects safe diagnostic/error/warning records and nonsecret
results. Unavailable receivers cannot fail valid work. Credential products are
never published: credentials requires result_delivery stdout. Other operations
may choose targets for outer result delivery. Machine
products are bounded to 2,097,152 serialized bytes excluding newline. Overflow is
`response_limit`, not silently shortened tokens/account arrays. Discovery
advertises product schemas, structured record bounds and delivery budgets.
Serialized credential buffers are transient and zeroized; output delivery is
checked. `invoke --stream` is rejected.

SIGINT/SIGTERM request cancellation in Core. Lock waiters poll cancellation every
20 ms and are joined before replying; the normal lock deadline remains 75 seconds.
Provider futures stop locally on cancellation; possible remote rotation retains
its durable intent and reports uncertainty. Logout still attempts local removal
and reports remote revocation honestly. Publication already completed keeps its
outcome. Blocking filesystem/terminal calls can delay shutdown; there is no hard
wall-clock guarantee for stalled kernel I/O. Terminal restoration errors are
reported, not silently converted to cancellation.

### Configuration

- Human commands accept `--directory <absolute-path>`. With no argument they select Auth through the ordinary [instance entry](../../docs/instance-paths.md). Structured requests require `config.directory`.
- Login: `--account` selects saved registration; `--port` defaults to `0`
  (OS-selected loopback port); `--enable-plan` requests plan-usage consent.
- Human commands: `--observation-socket-path <absolute-path>` builds a client-selected diagnostic output target. Machine invocations use output_targets only.
- Credentials are plaintext, protected by owner-only permissions (`700`/`600`),
  not encryption. Keep them outside the checkout.

## Explicit default account

The public machine operations `default_get` (`input: {}`) and `default_set`
(`input: {"default_account":"ACCOUNT_ID"}`) return
`{"default_account":"ACCOUNT_ID"}` or null when unset. Explicit null clears the
selection; a missing field is rejected. Auth stores it under the existing lock
and atomic publication. Selection requires a saved account, but does not check
credentials, refresh or authenticate. Login and account ordering never select a
default. Display names are presentation only; the stable ID is retained.

Use `mrc-auth default-account ACCOUNT_ID`, with no argument to read it or
`--clear` to clear it. A goal's explicit account takes precedence during Submit preparation.

## Account-data capabilities

Auth resolves the selected local account and owns provider access. The CLI presents the result. A local identity query uses saved account metadata. The experimental Codex login method also supports a read-only usage request. Dynamic-login usage and the other unimplemented remote queries return `unsupported` without acquiring credentials or probing an endpoint. See [login methods and operation defaults](#login-methods-and-operation-defaults) for method selection and provider routing.

### Structured outcomes

Wire owns `AccountData`: account ID, original query, observation time, outcome,
optional HTTP status/request ID, and an open JSON payload. The existing selected
`data / account.data` surface and normal product delivery are unchanged.

- `success`: local identity, or a 2xx response from the optional quota request.
- `unsupported`: Auth capability outcome, no HTTP status or provider request ID.
  Payload code `account_query_not_established_for_grant`, grant/resource, required
  provider contract fields and the documented usage-settings URL. No fake quota.
- `rejected`: actual provider response, with HTTP status and provider payload.
  The contract and CLI preserve this distinct outcome, including
  `401 / no_matching_rule / rejected_by_access_enforcement`. It is not automatically
  expired login, exhausted quota, or unsupported capability. The optional `codex` quota path preserves actual provider rejections; the
  dynamic-grant path still performs no speculative remote requests.

CLI normal and `--raw` views distinguish these outcomes. Missing percentages,
credits and resets stay missing; provider-window formatting does not manufacture
a universal refill interval. No scopes, authentication flow, account configuration,
legacy credential sources, daemons or background queries are added.

For the dynamic login method, a supported remote usage query would require a documented endpoint and grant for MRC's registered client. Operators can also consult [ChatGPT Settings → Usage](https://chatgpt.com/settings/usage).

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
