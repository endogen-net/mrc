#!/usr/bin/env bash
# Run on a Linux machine that permits AF_UNIX and subprocess groups. No live provider.
# Actual SSH/chroot acceptance is separate and explicitly privileged; see tests/runtime-gate-ssh.py.
set -euo pipefail
root=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
umask 077
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/.acceptance-target}"
case "$CARGO_TARGET_DIR" in /*) ;; *) echo 'CARGO_TARGET_DIR must be absolute' >&2; exit 2;; esac
make PROFILE=debug ALL=1
bins="$CARGO_TARGET_DIR/debug"
export MRC_STATE_TEST_EXECUTABLE="$bins/mrc-state"
export MRC_STATE_BINARY="$bins/mrc-state"
export MRC_EXECUTE_BINARY="$bins/mrc-execute"
export MRC_UNDERSTANDING_BINARY="$bins/mrc-understanding"
export MRC_RUNTIME_GATE_BINARY="$bins/mrc-runtime-gate"
export MRC_RUNTIME_INVOKE_BINARY="$bins/mrc-runtime-invoke"
export MRC_RUN_TEST_EXECUTE="$bins/mrc-execute"
for component in wire output turn queue runtime-gate execute run broker host setup submit cli tools/queue tools/understanding; do
    cargo test --locked --manifest-path "components/$component/Cargo.toml"
done
cargo test --locked --manifest-path components/tools/understanding/Cargo.toml --test composition -- --ignored
cargo test --locked --manifest-path components/tools/understanding/Cargo.toml --test executable real_publication_current_conflict_and_protected_fields -- --ignored
python3 tests/output-outcomes.py --bin-dir "$bins"
python3 tests/output-sockets.py --bin-dir "$bins"
python3 tests/ownership-check.py --bin-dir "$bins"
python3 tests/communication.py --bin-dir "$bins"
python3 tests/runtime-gate.py --bin-dir "$bins"
sh tests/make-install.sh
