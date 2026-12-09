# Repeatable verification

Keep tests that protect supported behavior, consequential failure boundaries or
reproduced regressions. This is a source collection, not an archive of old runs.
A passing focused check is evidence for its assertions, not general acceptance
of an installation, publication or live deployment.

## Layout

- `components/<component>/`: external component contract/regression tests.
  Tool tests use `components/tools/<tool>/` to match their implementation owners.
  Keep each test's fixtures, local helper modules and synthetic executables here.
- `integration/`: checks spanning owners; grouped under `history/`, `output/`,
  `runtime/` and `terminal/` where appropriate. Ownership and reporting-entrypoint
  checks live directly in this directory.
- `installation/`: Make/install packaging, emergency-entry and repository-layout
  checks. The mocked Make check does not install on the host. The system-install
  check stages a disposable checkout and temporary DESTDIR.
- `ssh/`: route/transport checks with explicit SSH prerequisites. Do not run these
  against arbitrary configured hosts.
- `support/`: genuinely shared Rust reporting/error-isolation helpers. Do not
  duplicate them for each component.

Small Rust unit tests remain beside their implementation. External Rust tests
are declared with `[[test]]` paths in the owning component's Cargo manifest;
Cargo remains the discovery mechanism. Test-only example executables also have
explicit Cargo paths here. Wire's schema-export utility is implementation support
in `components/wire/src/schema_export.rs`, not a test fixture.

## Start with the affected checks

Run commands from the repository root. Rust/Cargo and Python 3.11+ are required
for the relevant checks. Most process tests require Unix sockets; some CLI tests
also create a pseudo-terminal and require Python. Build output is disposable.
To share build output, select an **absolute** `CARGO_TARGET_DIR`; `make
print-target-dir` reports the suite default. Do not assume a previously installed
binary matches the checkout.

Cheap layout and packaging checks (no provider, SSH or daemon setup):

```sh
python3 tests/installation/test_layout.py
sh tests/installation/make-install.sh
python3 tests/components/run/live_check_test.py
```

List and select a component's ordinary Rust tests without introducing a second
runner or a duplicated package catalogue:

```sh
cargo metadata --no-deps --format-version 1 --manifest-path components/cli/Cargo.toml
cargo test --locked --manifest-path components/cli/Cargo.toml --test layered_maps
cargo test --locked --manifest-path components/wire/Cargo.toml --test submission_interfaces
```

`cargo check --locked --tests --manifest-path components/COMPONENT/Cargo.toml`
checks compilation of test targets without executing them. Even a component
suite can launch controlled child processes: read the selected target before
running unfamiliar tests. There is deliberately no command that silently runs
all live, SSH, installation and local checks together.

## Script prerequisites and effects

Python scripts are not uniformly unittest modules. Some accept required binary
arguments, some build their dependencies, and some perform work immediately.
Read the module's usage and argument parser before invocation; do **not** discover
all scripts by importing them, or recursively execute every `.py` file.

- `components/run/live_check.py` is an explicit live-provider check. It builds
  components and uses the selected account. `live_check_test.py` only tests that
  harness using substitutes; it does not call a provider.
- `components/model-simulator/turn_interop.py` requires explicit simulator and
  Turn binaries. Its provider endpoint is a local simulator, not a live account.
- `components/invocation/client_commands_ssh_check.py`,
  `components/flow/mailbox_binding_check.py` and scripts in `ssh/` require the
  documented explicit SSH selection. Review remote effects before running.
- `components/bubblepicker/terminal.py` and CLI terminal tests use a PTY; they
  should not be mistaken for interactive production clients.
- `components/wizard/` lifecycle/bundle checks use disposable private runtimes
  and supplied native launchers. They may compile or exercise process shutdown;
  never substitute a production private runtime directory.
- `components/scratch/scratch.py`, `integration/history/`, `integration/output/`
  and `integration/runtime/` primarily use supplied freshly built binaries with
  controlled endpoints and temporary stores. Their command lines identify the
  required binary directory. They are not zero-dependency syntax checks.
- `installation/system-install.py` exercises bundled packaging with substitutes
  and an isolated DESTDIR; read its `--bundle` option for the alternative real
  bundle input.
- Files inside `fixtures/`, `helpers/` and `support/` are dependencies, not a list
  of tests to execute independently. The Auth private key is deliberately
  synthetic test material, never an operational credential.

## Retained external data

Keep file inputs under `components/<owner>/fixtures/`, including inputs used by
inline Rust tests. The retained JSON/PEM inputs are:

| Owner | Inputs relative to its `fixtures/` directory | Consumer / purpose |
| --- | --- | --- |
| Auth | `test-only-rsa.pem`, `jwks.json`, `account-data/usage.json` | Local mock identity provider and lossless usage-data tests in `components/auth/src/tests.rs`. See the [fixture notes](components/auth/fixtures/README.md). |
| Consolidate | `request.json` | Request/configuration decoding in `components/consolidate/src/tests.rs`. |
| Flow | `tools.json` | Tool configuration contract in `components/flow/src/tests.rs`. |
| Gateway | `auth-v2.json` | Deterministic interoperability vector in `components/gateway/src/auth_tests.rs`. |
| Model Simulator | `tool-round-trip.json` | Scenario decoding in `components/model-simulator/src/main.rs`. |
| Setup | `runtime.json`, `tools.json` | Profile decoding in `components/setup/src/tests.rs`. |
| Submit | `standalone.json` | Standalone request decoding in `components/submit/src/tests.rs`. |

The root `publication.json` selects JSON and PEM test data through
`tests/**/fixtures/**/*.json` and `tests/**/fixtures/**/*.pem`. Filename selection
does not establish that the contents are safe to publish. The Auth private key
also has a separate exact-content hash approval in the publication system; other
keys or changed key material require a new review.
Do not install these inputs as product configuration. New inputs need a consumer
and synthetic-content review, even when an existing publication pattern matches.

## Maintenance

Update affected checks with intentional contract changes. Prefer assertions on
owner results, uncertainty, preservation and targeting over incidental wording.
Do not weaken assertions merely to obtain a pass, and do not delete an unrun
check just because its prerequisites are inconvenient. Remove a check when its
contract is retired or genuinely duplicated; preserve valuable regressions.

Examples used by tests are local fixtures. User-facing examples belong in a
component README or root `docs/`, not in a second unmaintained example tree.
Operational helpers (such as Gateway configuration) are not tests.

Keep generated logs, captures, investigation scripts and run reports outside
this tree, under `dev-local/tmp/handoffs/<task>/` when a handoff is needed.
Publication must include required test fixtures explicitly: approving Rust,
Python and shell extensions alone does not include JSON or PEM fixtures.
