#!/usr/bin/env python3
"""Private executable acceptance. No installed services/configuration are used.
Build the five applications into one target, then pass its debug directory:
python3 tests/installation/emergency_entries.py /absolute/target/debug
"""
import errno
import fcntl
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest

BINS = Path(sys.argv.pop(1)).resolve()


class Entries(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="mrc-entry-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.state = self.root / "state"
        self.env = {"HOME": str(self.root), "XDG_CONFIG_HOME": str(self.root / "config"),
                    "XDG_DATA_HOME": str(self.root / "data"), "XDG_STATE_HOME": str(self.state),
                    "PATH": "/usr/bin:/bin", "TERM": "dumb"}

    def run_app(self, app, *args, **kw):
        return subprocess.run([str(BINS / app), *map(str, args)], env=self.env,
                              input=kw.pop("input", b""), capture_output=True, timeout=8, **kw)

    def records(self):
        files = list((self.state / "mrc/emergency").glob("*.jsonl"))
        result = []
        for path in files:
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            self.assertEqual(path.parent.stat().st_mode & 0o777, 0o700)
            data = path.read_bytes()
            self.assertTrue(data.endswith(b"\n"))
            result.extend(json.loads(line) for line in data.splitlines())
        return result

    def failure(self, app, *args):
        output = self.run_app(app, *args)
        self.assertNotEqual(output.returncode, 0, output)
        records = self.records()
        self.assertEqual(len(records), 1, records)
        self.assertEqual(records[0]["component"], app)
        self.assertEqual(records[0]["phase"], "startup")
        return records[0], output

    def gate_config(self):
        config = self.root / "gate.json"
        config.write_text(json.dumps({"socket_path": str(self.root / "gate.sock"),
            "targets": {}, "max_connections": 2, "max_timeout_seconds": 5}))
        return config

    def test_gate_lock_contention_preserves_errno(self):
        config = self.gate_config()
        with (self.root / "gate.lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            record, _ = self.failure("mrc-runtime-gate", "serve", "--config", config)
            self.assertEqual(record["facts"]["native"]["errno"], errno.EAGAIN)

    def test_gate_bind_failure_leaves_existing_path(self):
        config = self.gate_config()
        path = self.root / "gate.sock"
        path.write_text("not a socket")
        record, _ = self.failure("mrc-runtime-gate", "serve", "--config", config)
        self.assertEqual(record["facts"]["native"]["errno"], errno.EADDRINUSE)
        self.assertEqual(path.read_text(), "not a socket")

    def test_gate_configuration_failure(self):
        self.failure("mrc-runtime-gate", "serve", "--config", self.root / "absent")

    def test_broker_lock_contention_preserves_errno(self):
        with (self.root / "lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            record, _ = self.failure("mrc-broker", "--directory", self.root)
            self.assertEqual(record["facts"]["native"]["errno"], errno.EAGAIN)

    def test_broker_bind_failure(self):
        (self.root / "control.sock").write_text("occupied")
        self.failure("mrc-broker", "--directory", self.root)
        self.assertEqual((self.root / "control.sock").read_text(), "occupied")

    def test_error_storage_startup_failure(self):
        path = self.root / "not-directory"
        path.write_text("preserve")
        self.failure("mrc-error", "serve", "--socket", self.root / "error.sock", "--directory", path)
        self.assertEqual(path.read_text(), "preserve")

    def test_wizard_own_auth_storage_failure(self):
        path = self.root / "bad-auth"
        path.write_text("preserve")
        self.failure("mrc-wizard", "--auth-directory", path)
        self.assertEqual(path.read_text(), "preserve")

    def test_no_emergency_on_help_or_discovery(self):
        for app, args in [("mrc-wizard", ["--help"]),
                          ("mrc-runtime-gate", ["--help"]), ("mrc-broker", ["--help"]),
                          ("mrc-error", ["describe", "--json"])]:
            with self.subTest(app=app):
                self.assertEqual(self.run_app(app, *args).returncode, 0)
        self.assertEqual(self.records(), [])

    def test_wizard_target_handoff_failure_is_working_data(self):
        output = self.run_app("mrc-wizard", "--investigation-context", self.root / "missing-target", input=b"n\n")
        self.assertEqual(output.returncode, 0, output.stderr)
        self.assertIn(b"Continuing independently", output.stderr)
        self.assertEqual(self.records(), [])

    def test_query_failure_is_not_error_service_startup(self):
        output = self.run_app("mrc-error", "list", "--socket", self.root / "absent.sock")
        self.assertNotEqual(output.returncode, 0)
        self.assertEqual(self.records(), [])

    def test_invalid_arguments_exclude_values(self):
        secret = "SECRET-do-not-retain"
        for app in ["mrc-wizard", "mrc-broker", "mrc-runtime-gate"]:
            with self.subTest(app=app):
                output = self.run_app(app, "--invalid", secret)
                self.assertNotEqual(output.returncode, 0)
        records = self.records()
        self.assertEqual(len(records), 3)
        self.assertNotIn(secret, json.dumps(records))

    def test_journal_failure_says_retention_unconfirmed(self):
        self.state.write_text("not a directory")
        output = self.run_app("mrc-runtime-gate", "serve", "--config", self.root / "missing")
        self.assertNotEqual(output.returncode, 0)
        self.assertIn(b"retention unconfirmed", output.stderr)
        self.assertEqual(self.state.read_text(), "not a directory")

    def stop(self, child):
        if child.poll() is None:
            child.send_signal(signal.SIGTERM)
        try:
            out, err = child.communicate(timeout=8)
        except subprocess.TimeoutExpired:
            child.kill()
            child.communicate()
            self.fail("private service did not settle")
        return out, err

    def test_serving_and_bad_requests_do_not_create_emergencies(self):
        # A rejected request occurs after the scope closes; shutdown is manual.
        for app in ["mrc-runtime-gate", "mrc-broker", "mrc-error"]:
            with self.subTest(app=app):
                d = self.root / app
                d.mkdir(mode=0o700)
                if app == "mrc-runtime-gate":
                    path = d / "gate.sock"
                    cfg = d / "config.json"
                    cfg.write_text(json.dumps({"socket_path": str(path), "targets": {},
                        "max_connections": 2, "max_timeout_seconds": 5}))
                    args = ["serve", "--config", str(cfg)]
                elif app == "mrc-broker":
                    path = d / "control.sock"
                    args = ["--directory", str(d)]
                else:
                    path = d / "error.sock"
                    args = ["serve", "--socket", str(path), "--directory", str(d / "archive")]
                child = subprocess.Popen([str(BINS / app), *args], env=self.env,
                                         stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                try:
                    until = time.monotonic() + 5
                    while not path.exists() and child.poll() is None and time.monotonic() < until:
                        time.sleep(0.01)
                    self.assertTrue(path.exists(), app)
                    with socket.socket(socket.AF_UNIX) as client:
                        client.settimeout(2)
                        client.connect(str(path))
                        client.sendall(b"not JSON\n")
                        client.shutdown(socket.SHUT_WR)
                        client.recv(65536)
                finally:
                    _, err = self.stop(child)
                self.assertEqual(child.returncode, 0, err)
                self.assertEqual(self.records(), [])


if __name__ == "__main__":
    unittest.main()
