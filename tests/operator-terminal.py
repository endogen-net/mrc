#!/usr/bin/env python3
"""Exercise the real terminal tool, mailbox service and CLI terminal code in two PTYs."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import struct
import subprocess
import tempfile
import termios
import time
import uuid

F9 = b"\x1b[20~"


class Attachment:
    def __init__(self, directory, probe, prefs=None):
        self.directory = directory
        directory.mkdir()
        if prefs:
            (directory / "preferences.json").write_text(json.dumps(prefs))
        self.master, slave = os.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 160, 0, 0))

        def foreground():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.process = subprocess.Popen(
            [probe, directory], stdin=slave, stdout=slave, stderr=slave,
            env=dict(os.environ, TERM="xterm-256color", NO_COLOR="1"),
            preexec_fn=foreground,
        )
        os.close(slave)
        self.transcript = bytearray()

    def drain(self, seconds):
        if select.select([self.master], [], [], seconds)[0]:
            try:
                self.transcript.extend(os.read(self.master, 65536))
            except OSError:
                pass

    def binding(self):
        limit = time.monotonic() + 12
        while not (self.directory / "endpoint").exists():
            self.drain(.05)
            assert self.process.poll() is None and time.monotonic() < limit, bytes(self.transcript)
        return json.loads((self.directory / "endpoint").read_text())

    def wait_for(self, pattern, since):
        limit = time.monotonic() + 8
        while pattern not in self.transcript[since:]:
            self.drain(.05)
            assert self.process.poll() is None and time.monotonic() < limit, bytes(self.transcript[since:])

    def close(self):
        (self.directory / "stop").touch()
        try:
            self.process.wait(timeout=8)
        finally:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait()
            os.close(self.master)


def start(tool, root, args, config, launcher=None):
    envelope = dict(protocol="mrc-component", version=1, trace_id=str(uuid.uuid4()),
                    operation="user_terminal_interaction", input=dict(cwd=str(root), argv=args),
                    config=dict(operator_terminal=True, **config))
    proc = subprocess.Popen(launcher or [tool, "invoke"], stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    proc.stdin.write(json.dumps(envelope).encode() + b"\n")
    proc.stdin.close()
    proc.stdin = None
    return proc


def result(proc, timeout=10):
    stdout, stderr = proc.communicate(timeout=timeout)
    assert proc.returncode == 0, (stdout, stderr)
    assert b"private-tty-value" not in stdout + stderr
    return json.loads(stdout)["result"]


def exercise(root, probe, tool, long_test):
    attachments = []
    try:
        for name in ["A", "B"]:
            attachments.append(Attachment(root / name, probe))
        a, b = attachments
        address_a, address_b = a.binding()["local"], b.binding()["local"]
        assert address_a != address_b
        route = dict(terminal_endpoint=address_a)
        assert result(start(tool, root, ["true"], {})) == {"status": "no_attached_cli"}
        assert result(start(tool, root, ["true"], {"terminal_route_unavailable": True})) == {"status": "route_unavailable"}
        assert result(start(tool, root, ["true"], dict(route, terminal_target="unknown"))) == {"status": "unknown_target"}

        wrong = dict(address_a, instance_id=address_b["instance_id"])
        assert result(start(tool, root, ["touch", "unwanted"], dict(terminal_endpoint=wrong))) == {"status": "no_attached_cli"}
        command = ["/bin/sh", "-c", 'printf "type test value: "; read -r line; test "${#line}" = 17 && exit 17; exit 3']
        begin = len(a.transcript)
        proc = start(tool, root, command, route)
        a.wait_for(b"F9 to run", begin)
        b.drain(.1)
        assert b"F9 to run" not in b.transcript
        os.write(b.master, F9)
        assert result(start(tool, root, ["touch", "unwanted"], route)) == {"status": "busy"}
        assert proc.poll() is None
        os.write(a.master, F9)
        # Wait for child output after the approval banner (the preview also contains this string).
        a.wait_for(b"type test value: ", a.transcript.index(b"F9 to run", begin))
        os.write(a.master, b"private-tty-value\n")
        assert result(proc) == {"status": "exited", "exit_code": 17}
        begin = len(a.transcript)
        proc = start(tool, root, ["touch", "unwanted"], route)
        a.wait_for(b"F9 to run", begin)
        os.write(a.master, b"\x1b")
        assert result(proc) == {"status": "declined"}

        if long_test:
            begin = len(a.transcript)
            proc = start(tool, root, ["touch", "unwanted"], route)
            a.wait_for(b"F9 to run", begin)
            assert result(proc, 40) == {"status": "expired"}
            os.write(a.master, F9)
        begin = len(a.transcript)
        proc = start(tool, root, ["/bin/sleep", "10"], route)
        a.wait_for(b"F9 to run", begin)
        os.write(a.master, F9)
        a.wait_for(b"\x1b[?2004l", a.transcript.index(b"F9 to run", begin))
        a.close()
        attachments.remove(a)
        assert result(proc)["status"] == "outcome_unknown"
        assert result(start(tool, root, ["touch", "unwanted"], route)) == {"status": "no_attached_cli"}
        assert not (root / "unwanted").exists()
    finally:
        for attachment in attachments:
            attachment.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path, help="directory with mrc-mailbox and mrc-tool-terminal")
    parser.add_argument("probe", type=Path, help="compiled operator-terminal-fixture example")
    parser.add_argument("--ssh-host", help="OpenSSH alias of an executor for the real reverse-forward test")
    parser.add_argument("--ssh-config", type=Path, help="its trusted OpenSSH configuration")
    parser.add_argument("--remote-tool", help="absolute path to the built terminal tool on that host")
    parser.add_argument("--quick", action="store_true", help="omit the 30-second real-time expiry case")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="mrc-pty-") as tmp:
        root = Path(tmp)
        probe = root / "fixture"
        shutil.copy2(args.probe, probe)
        (root / "mrc-mailbox").symlink_to((args.bins / "mrc-mailbox").resolve(strict=True))
        exercise(root, probe, (args.bins / "mrc-tool-terminal").resolve(strict=True), not args.quick)
        if any((args.ssh_host, args.ssh_config, args.remote_tool)):
            if not all((args.ssh_host, args.ssh_config, args.remote_tool)) or not args.remote_tool.startswith("/"):
                parser.error("SSH checks require --ssh-host, --ssh-config, and an absolute --remote-tool")
            ssh = shutil.which("ssh")
            config = args.ssh_config.resolve(strict=True)
            connection = dict(ssh_binary=ssh, destination=args.ssh_host, config_file=str(config))
            remote = Attachment(root / "SSH", probe, dict(terminal_requester_ssh=connection))
            try:
                binding = remote.binding()["remote"]
                assert binding and binding[0] == connection
                launcher = [ssh, "-F", str(config), "-o", "BatchMode=yes", "-T", "--",
                            args.ssh_host, shlex.join([args.remote_tool, "invoke"])]
                command = ["/bin/sh", "-c", 'test "$1" = "an argument" && exit 23', "sh", "an argument"]
                route = dict(terminal_endpoint=binding[1], terminal_default_target="remote_executor")
                proc = start(None, "/tmp", command, route, launcher=launcher)
                remote.wait_for(b"F9 to run", 0)
                os.write(remote.master, F9)
                assert result(proc, 20) == {"status": "exited", "exit_code": 23}
            finally:
                remote.close()
    print("Operator terminal PTY checks passed")


if __name__ == "__main__":
    main()
