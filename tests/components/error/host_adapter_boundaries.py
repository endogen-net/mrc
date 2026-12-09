#!/usr/bin/env python3
"""Public archive checks for Host and process-adapter evidence gaps.
Usage: host_adapter_boundaries.py /absolute/shared-target/debug
Only private stores/services and controlled dependency peers are used. No client
transcript is consulted for reconstruction. No stored execution state is edited.
"""
import base64
import json
import os
import pathlib
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid

from error_chain import rpc
from runtime_chain import stop, wait_socket
from runtime_boundaries import headers


def check_attachment(archive, report, name, expected, complete, ended_by):
    metadata = rpc(archive, "get", dict(report_id=report["report_id"]))
    attachment, = metadata["attachments"]
    assert attachment["report_complete"] is True and attachment["valid"] is True, attachment
    assert attachment["end"]["source_complete"] is complete, attachment
    assert attachment["end"]["ended_by"] == ended_by, attachment
    received = bytearray()
    while len(received) < len(expected):
        piece = rpc(archive, "read_evidence", dict(report_id=report["report_id"], attachment=name,
                                                 offset=len(received), length=min(4096, len(expected)-len(received))))
        data = base64.b64decode(piece["data_base64"], validate=True)
        assert data
        received.extend(data)
    assert bytes(received) == expected


def host_request(operation, **values):
    return dict(protocol="mrc-host", version=22, request_id=str(uuid.uuid4()),
                trace_id=str(uuid.uuid4()), command=dict(operation=operation, **values))


def exchange(path, request):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
        stream.settimeout(10)
        stream.connect(str(path))
        stream.sendall(json.dumps(request).encode() + b"\n")
        with stream.makefile("rb") as reader:
            reply = json.loads(reader.readline(1024 * 1024))
    assert reply["request_id"] == request["request_id"] and reply["trace_id"] == request["trace_id"]
    return reply


def invoke(binaries, archive, env, executable, request):
    result = subprocess.run([str(binaries / "mrc-observe"), "--error-socket", str(archive), "--",
                             str(binaries / executable), "invoke"],
                            input=json.dumps(request).encode() + b"\n", capture_output=True,
                            env=env, timeout=35)
    assert result.returncode == 1, (executable, result.returncode, result.stdout, result.stderr[-2000:])
    return headers(archive, request["trace_id"])


def host_adapter(binaries, archive, env, root):
    path = root / "oversized.sock"
    errors = []
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
        listener.bind(str(path))
        listener.listen()
        listener.settimeout(10)

        def peer():
            try:
                connection, _ = listener.accept()
                with connection:
                    connection.settimeout(10)
                    with connection.makefile("rb") as reader:
                        json.loads(reader.readline())
                    try:
                        connection.sendall(b"x" * (16_777_216 + 4096))
                    except BrokenPipeError:
                        pass  # Capturing at the bound deliberately closes the peer.
            except Exception as error:
                errors.append(error)

        worker = threading.Thread(target=peer)
        worker.start()
        request = dict(protocol="mrc-component", version=1, trace_id=str(uuid.uuid4()),
                       request_id="host-limit", operation="activity_list", input={},
                       config=dict(host_socket_path=str(path), timeout_seconds=3))
        try:
            reports = invoke(binaries, archive, env, "mrc-host-client", request)
        finally:
            worker.join(12)
        assert not worker.is_alive() and not errors, errors
    matching = [r for r in reports if r["component"] == "mrc-host-client" and r["facts"].get("phase") == "validate_reply" and r.get("attachments")]
    assert len(matching) == 1, reports
    report, = matching
    check_attachment(archive, report, "rejected_reply", b"x" * 4096, False, "source_limit")
    print("PASS Host adapter bounded reply is an incomplete prefix")


def process_capture(binaries, archive, env, root, mode):
    script = root / ("gate-" + mode)
    body = "sys.stdout.buffer.write(b'{\"fixture\":');sys.stdout.flush()\n"
    if mode == "cancel":
        body += "os.kill(os.getppid(),signal.SIGTERM)\ntime.sleep(30)\n"
    elif mode == "timeout":
        body += "time.sleep(30)\n"
    script.write_text("#!" + sys.executable + "\nimport sys,os,signal,time\nsys.stdin.read()\n" + body)
    script.chmod(0o700)
    request = dict(protocol="mrc-component", version=1, trace_id=str(uuid.uuid4()),
                   request_id="process-" + mode, operation="goal_list", input={},
                   config=dict(runtime_gate=dict(adapter_binary=str(script), socket_path=str(root / "unused.sock")),
                               goal=dict(database_path=str(root / "unused.db"), timeout_seconds=1)))
    reports = invoke(binaries, archive, env, "mrc-tool-goal", request)
    rejected = [r for r in reports if r["code"] == "dependency_product_invalid" and r.get("attachments")]
    assert len(rejected) == 1, reports
    metadata = rpc(archive, "get", dict(report_id=rejected[0]["report_id"]))
    attachment = metadata["attachments"][0]
    end = attachment["end"]
    assert attachment["report_complete"] is True and attachment["valid"] is True, attachment
    expected = dict(complete="eof", cancel="cancelled", timeout="cancelled")[mode]
    assert end["source_complete"] is (mode == "complete") and end["ended_by"] == expected, end
    assert end["bytes_emitted"] > 0
    check_attachment(archive, rejected[0], "rejected_product", b'{"fixture":', mode == "complete", expected)
    assert rejected[0]["dependencies"], rejected[0]
    print("PASS process capture", mode, "preserves its actual termination")


def host_service(binaries, archive, env, root):
    path, database = root / "host.sock", root / "queue.db"
    with (root / "host.stderr").open("wb") as log:
        service = subprocess.Popen([str(binaries / "mrc-observe"), "--error-socket", str(archive), "--",
                                    str(binaries / "mrcd"), "--socket", str(path), "--queue-database", str(database)],
                                   env=env, stdout=subprocess.DEVNULL, stderr=log)
        try:
            wait_socket(service, path)
            queue = exchange(path, host_request("queue_create", name="fixture"))["reply"]["queue_id"]
            request = host_request("queue_status", queue_id=queue)
            # Inject storage unavailability using a real SQLite lock, not invented
            # records or schema edits. The ordinary Host request encounters it.
            with sqlite3.connect(database) as lock:
                lock.execute("BEGIN EXCLUSIVE")
                rejected = exchange(path, request)
                lock.rollback()
            assert rejected["reply"]["type"] == "error", rejected
            deadline = time.monotonic() + 8
            while not any(r["report_id"] == rejected["report_id"] for r in headers(archive, request["trace_id"])):
                assert time.monotonic() < deadline, "request report did not reach Error"
                time.sleep(.01)
            original = rpc(archive, "get", dict(report_id=rejected["report_id"]))["header"]
            assert original["trace_id"] == request["trace_id"] and original["request_id"] == request["request_id"]
            assert original["operation"] == "queue_status" and len(original["causes"]) == 1, original
            native = rpc(archive, "get", dict(report_id=original["causes"][0]))["header"]
            assert native["code"] == "database_error" and native["facts"]["queue_id"] == queue
            assert native["trace_id"] == request["trace_id"] and native["request_id"] == request["request_id"]
            assert native["operation"] == "queue_status" and native["facts"]["native"]
            assert "sqlite" in native["facts"], native
            print("PASS Host request links its originating storage evidence and Queue")

            lost = host_request("open_session")
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
                stream.connect(str(path))
                # Close only our receive half before sending. Host can admit the
                # complete request, but its acknowledgement write must fail.
                stream.shutdown(socket.SHUT_RD)
                stream.sendall(json.dumps(lost).encode() + b"\n")
                stream.shutdown(socket.SHUT_WR)
                deadline = time.monotonic() + 8
                while True:
                    reports = headers(archive, lost["trace_id"])
                    if reports:
                        break
                    assert time.monotonic() < deadline, "acknowledgement failure was not archived"
                    time.sleep(.01)
            assert len(reports) == 1, reports
            failure = reports[0]
            assert failure["code"] == "control_transport_failed" and failure["facts"]["effects_uncertain"] is True, failure
            assert failure["request_id"] == lost["request_id"] and failure["operation"] == "open_session"
            assert failure["facts"]["exchange_phase"] == "write_acknowledgement" and failure["facts"]["native"]
            session = failure["facts"]["session_id"]
            assert exchange(path, host_request("unit_status", session_id=session))["reply"]["session_id"] == session
            print("PASS failed acknowledgement retains admitted identity without implying no effects")
        finally:
            stop(service)


def main():
    binaries = pathlib.Path(sys.argv[1]).resolve()
    for name in ["mrc-error", "mrc-observe", "mrcd", "mrc-host-client", "mrc-tool-goal"]:
        assert (binaries / name).is_file(), f"build current source first: {name}"
    directory = tempfile.mkdtemp(prefix="mrc-host-evidence-")
    print("Evidence:", directory, flush=True)
    root = pathlib.Path(directory)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("MRC_ERROR_", "MRC_EMERGENCY_"))}
    env.update(HOME=str(root), XDG_CONFIG_HOME=str(root/"config"), XDG_STATE_HOME=str(root/"state"),
               XDG_DATA_HOME=str(root/"data"))
    archive = root / "error.sock"
    with (root / "error.stderr").open("wb") as log:
        service = subprocess.Popen([str(binaries / "mrc-error"), "serve", "--socket", str(archive),
                                    "--directory", str(root / "store")],
                                   env=env, stdout=subprocess.DEVNULL, stderr=log)
        try:
            wait_socket(service, archive)
            host_adapter(binaries, archive, env, root)
            for mode in ["complete", "cancel", "timeout"]:
                process_capture(binaries, archive, env, root, mode)
            host_service(binaries, archive, env, root)
        finally:
            stop(service)
    print("PASS all six Host/process-adapter archive scenarios")


if __name__ == "__main__":
    main()
