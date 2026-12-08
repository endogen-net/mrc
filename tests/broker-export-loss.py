#!/usr/bin/env python3
"""Exercise the installed Broker protocol against a private, synthetic SSH transport."""
import argparse
import base64
from contextlib import ExitStack
import json
from pathlib import Path
import os
import shlex
import socket
import subprocess
import sys
import tempfile
import time
import uuid


def until(probe, description, seconds=6):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if result := probe():
            return result
        time.sleep(0.02)
    raise AssertionError(f"Timed out waiting for {description}")


def synthetic_ssh(args):
    # All markers are private to the test. Never execute remote commands.
    root = Path(args[args.index("-F") + 1]).parent
    if "-S" in args:
        master = Path(args[args.index("-S") + 1])
        ready = master.with_suffix(".ready")
        stop = master.with_suffix(".stop")
        down = root / (args[-1] + ".down")
        if "-M" in args:
            master.with_suffix(".started").touch()
            ready.touch()
            try:
                until(lambda: down.exists() or stop.exists(), "end of fixture master", 60)
                return 255 if down.exists() else 0
            finally:
                ready.unlink()
        operation = args[args.index("-O") + 1]
        if operation in ("check", "forward"):
            return 0 if ready.exists() and not down.exists() else 255
        if operation == "exit":
            stop.touch()
            return 0
    else:
        destination, script = args[-2:]
        down = root / (destination + ".down")
        if script.startswith("umask 077; mkdir -- "):
            with (root / "allocations").open("a") as log:
                print(destination, file=log)
            return 255 if down.exists() else 0
        if script.startswith("rm -f -- ") and down.exists():
            (root / "cleanup-started").touch()
            until((root / "release-cleanup").exists, "cleanup release", 15)
            return 255
        if script.startswith(("rm -f -- ", "rmdir -- ")):
            return 0
    raise AssertionError(f"Unknown fixture SSH operation {args!r}")


def line(value):
    return json.dumps(value, separators=(",", ":")).encode() + b"\n"


def exercise(binary, root, stack):
    directory = root / "broker"
    log = root / "reports.jsonl"
    fixture = root / "ssh"
    fixture.write_text("#!/bin/sh\nexec " + shlex.join(
        [sys.executable, str(Path(__file__).resolve())]) + ' "$@"\n')
    fixture.chmod(0o700)
    config = root / "config"
    config.touch()
    env = {k: v for k, v in os.environ.items() if not k.startswith("MRC_")}
    description = json.loads(subprocess.check_output([binary, "describe", "--json"], env=env))
    version = description["version"]
    stderr = stack.enter_context(log.open("wb"))
    broker = subprocess.Popen([binary, "--directory", directory], stderr=stderr, env=env)

    def shutdown():
        (root / "release-cleanup").touch()
        if broker.poll() is None:
            broker.terminate()
            try:
                broker.wait(timeout=20)
            except subprocess.TimeoutExpired:
                broker.kill()
                broker.wait()
    stack.callback(shutdown)
    control_path = directory / "control.sock"
    until(control_path.exists, "Broker listener")

    def exchange(resources, cmd):
        client = resources.enter_context(socket.socket(socket.AF_UNIX))
        client.settimeout(4)
        client.connect(str(control_path))
        request_id = str(uuid.uuid4())
        client.sendall(line(dict(protocol="mrc-broker", version=version,
                                 request_id=request_id, command=cmd)))
        reader = resources.enter_context(client.makefile("rb"))
        response = json.loads(reader.readline())
        assert response["request_id"] == request_id, response
        return response["reply"], reader

    def request(operation, **fields):
        with ExitStack() as conn:
            return exchange(conn, dict(operation=operation, **fields))[0]

    def reports(code, export_id):
        matches = []
        for raw in log.read_bytes().splitlines(keepends=True):
            if raw.endswith(b"\n"):
                report = json.loads(raw)
                if report.get("code") == code and report["facts"].get("export_id") == export_id:
                    matches.append(report)
        return matches

    paths = {name: request("open", target_id=name)["socket_path"]
             for name in ("local", "remote")}
    attached, reader = exchange(stack, dict(operation="attach", target_id="local"))
    assert attached["type"] == "attached"
    collection = request("configure_collection", target_id="local", enabled=True)["collection"]
    producer = stack.enter_context(socket.socket(socket.AF_UNIX))
    producer.settimeout(4)
    producer.connect(paths["local"])
    frames = []

    def deliver(index):
        data = line(dict(protocol="mrc-output", version=2, trace_id=str(uuid.uuid4()),
                         timestamp_ms=1, target_id="local", component="fixture", instance_id="one",
                         kind="diagnostic", surface="diagnostic", values={"": {"index": index}}))
        producer.sendall(data)
        assert reader.readline() == data, "existing local attachment lost a frame"
        frames.append(data)

    def route(destination):
        return request("route", target_id="remote", socket_path=paths["remote"],
                       connection=dict(ssh_binary=str(fixture), config_file=str(config),
                                       destination=destination))

    failed = route("server-a")
    other = route("server-b")
    assert failed["type"] == other["type"] == "exposed"
    assert failed["socket_path"] != other["socket_path"]
    deliver(1)

    down = root / "server-a.down"
    down.touch()
    until((root / "cleanup-started").exists, "retired route cleanup")
    loss, = reports("output_export_lost", failed["export_id"])
    assert loss["facts"]["exit_code"] == 255 and loss["facts"]["target_id"] == "remote"
    assert loss["facts"]["destination"] == "server-a" and loss["disposition"] == "observation"
    assert broker.poll() is None
    deliver(2)
    assert route("server-b") == other
    exports = request("inspect", target_id="remote")["endpoint"]["exports"]
    assert [e["export_id"] for e in exports] == [other["export_id"]], exports
    assert exports[0]["forward_process_alive"]
    allocations = root / "allocations"
    assert allocations.read_text().splitlines() == ["server-a", "server-b"]
    unavailable = route("server-a")
    assert unavailable == dict(type="error", code="export_unavailable", effects_uncertain=True)
    assert len(list(directory.glob("*.started"))) == 2

    down.unlink()
    replacement = route("server-a")
    assert replacement["type"] == "exposed"
    assert replacement["export_id"] != failed["export_id"]
    assert replacement["socket_path"] != failed["socket_path"]
    # The new allocation can complete while the old namespace cleanup is pending.
    (root / "release-cleanup").touch()
    cleanup, = until(lambda: reports("output_export_cleanup_unconfirmed", failed["export_id"]),
                     "separate uncertain cleanup report")
    assert cleanup["related"] == [loss["report_id"]]
    assert cleanup["facts"]["effects_uncertain"] is True
    assert cleanup["facts"]["remote_socket"] == failed["socket_path"]

    assert route("server-a") == replacement and route("server-b") == other
    assert allocations.read_text().splitlines() == ["server-a", "server-b", "server-a", "server-a"]
    assert len(list(directory.glob("*.started"))) == 3
    deliver(3)
    saved = request("read_collection", target_id="local", collection_id=collection["collection_id"],
                    offset=0, max_bytes=65536, wait_ms=0)
    assert saved["collection"]["collection_id"] == collection["collection_id"]
    assert base64.b64decode(saved["data_base64"], validate=True) == b"".join(frames)
    broker.terminate()
    assert broker.wait(timeout=15) == 0, log.read_text()
    assert len(reports("output_export_lost", failed["export_id"])) == 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--broker", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="mrc-br-") as tmp, ExitStack() as stack:
        try:
            exercise(args.broker.resolve(), Path(tmp), stack)
        except Exception:
            log = Path(tmp) / "reports.jsonl"
            if log.exists():
                print(log.read_text(), file=sys.stderr)
            raise
    print("PASS: lost SSH export isolated, local attachment and collection survived, fresh route prepared")


if __name__ == "__main__":
    if sys.argv[1:2] == ["-F"]:
        sys.exit(synthetic_ssh(sys.argv[1:]))
    main()
