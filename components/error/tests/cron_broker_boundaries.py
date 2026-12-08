#!/usr/bin/env python3
"""Public archive regressions for Cron context/links and Broker evidence coverage.
Usage: cron_broker_boundaries.py /absolute/target/debug
Real Cron, Broker client, Invocation observer and Error; controlled AF_UNIX peers.
All state/services are private. No installed configuration or credentials used.
"""
import base64
import json
import os
import pathlib
import socket
import subprocess
import sys
import tempfile
import threading
import time
import uuid

from error_chain import rpc
from runtime_chain import stop, wait_socket
from runtime_boundaries import headers


def encode(value):
    return json.dumps(value).encode() + b"\n"


def cron_rpc(path, command):
    rid = str(uuid.uuid4())
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(5)
        connection.connect(str(path))
        connection.sendall(encode(dict(protocol="mrc-cron", version=2, request_id=rid, command=command)))
        response = json.loads(connection.makefile("rb").readline())
    assert response["request_id"] == rid, response
    return rid, response["reply"]


def host_fixture(path):
    # A controlled owner rejection on a different trace tests explicit navigation,
    # not an assumption that every linked report appears in a same-trace query.
    instance = str(uuid.uuid4())
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(path)
        listener.listen()
        while True:
            connection, _ = listener.accept()
            with connection:
                request = json.loads(connection.makefile("rb").readline())
                report_id = str(uuid.uuid4())
                report = dict(protocol="mrc-message", version=2, record="report", report_id=report_id,
                              instance_id=instance, component="controlled-host", component_version="fixture",
                              timestamp_ms=int(time.time()*1000), trace_id=str(uuid.uuid4()),
                              request_id=request["request_id"], operation=request["command"]["operation"],
                              level="error", disposition="observation", code="controlled_rejection",
                              message="Controlled service rejection", facts_version=1, facts=dict(owner_marker="host"))
                sys.stderr.buffer.write(encode(report))
                sys.stderr.flush()
                connection.sendall(encode(dict(protocol="mrc-host", version=22,
                    request_id=request["request_id"], trace_id=request["trace_id"], report_id=report_id,
                    reply=dict(type="error", code="collection_unavailable", uncertain=True))))


def cron(bins, archive, env, root):
    host_path, cron_path = root/"host.sock", root/"cron.sock"
    logs, processes = [], []

    def start(command, path):
        log = (root/f"cron-{len(logs)}.stderr").open("wb")
        logs.append(log)
        process = subprocess.Popen([str(bins/"mrc-observe"), "--error-socket", str(archive), "--", *command],
                                   env=env, stdout=subprocess.DEVNULL, stderr=log)
        processes.append(process)
        wait_socket(process, path)

    try:
        start([sys.executable, __file__, "--host-fixture", str(host_path)], host_path)
        endpoint = dict(command="/bin/false", args=[])
        runtime = dict(host_socket_path=str(host_path), broker_socket_path=str(root/"unused-broker"),
                       submit_endpoint=endpoint, submission=dict(setup_endpoint=endpoint, auth_endpoint=endpoint,
                       consolidate_endpoint=endpoint), runtime_directory=str(root),
                       actor_id="fixture-model", timeout_seconds=2)
        config = root/"cron.json"
        config.write_text(json.dumps(dict(socket_path=str(cron_path), database_path=str(root/"cron.sqlite"), runtime=runtime)))
        start([str(bins/"mrc-crond"), "--config", str(config)], cron_path)
        secret = "private-prompt-not-diagnostic-context"
        queue = str(uuid.uuid4())
        spec = dict(queue_id=queue, submission=dict(prompt=secret, runtime="fixture"), schedule=dict(type="manual"),
                    enabled=True, skip_if_queued=False)
        _, added = cron_rpc(cron_path, dict(operation="add", input=spec))
        schedule = added["entry"]["id"]
        request_id, failed = cron_rpc(cron_path, dict(operation="start", input=dict(id=schedule)))
        assert failed["type"] == "error" and failed["effects_uncertain"] is True, failed
        missing = str(uuid.uuid4())
        read_id, absent = cron_rpc(cron_path, dict(operation="read", input=dict(id=missing)))
        assert absent["type"] == "error" and absent["code"] == "not_found", absent
        interval = dict(spec, schedule=dict(type="interval", seconds=1))
        _, timed = cron_rpc(cron_path, dict(operation="add", input=interval))
        timed_id = timed["entry"]["id"]
        deadline = time.monotonic()+6
        tick = None
        while tick is None:
            for item in rpc(archive, "list", dict(limit=100))["reports"]:
                if item.get("code") == "dependency_error":
                    candidate = rpc(archive, "get", dict(report_id=item["report_id"]))["header"]
                    if candidate["facts"].get("schedule_id") == timed_id:
                        tick = candidate
            assert time.monotonic() < deadline, "background trigger report was not retained"
            if tick is None:
                time.sleep(.03)
        # Settle observers before checking the durable contents; no terminal text
        # is used to reconstruct the failure.
        stop(processes.pop())
        stop(processes.pop())
        report = rpc(archive, "get", dict(report_id=failed["report_id"]))["header"]
        assert report["operation"] == "start" and report["request_id"] == request_id, report
        assert report["facts"]["schedule_id"] == schedule and report["facts"]["queue_id"] == queue, report
        assert report["facts"]["effects_uncertain"] is True
        boundary_id, = report["causes"]
        boundary = rpc(archive, "get", dict(report_id=boundary_id))["header"]
        assert boundary["operation"] == "queue_append" and boundary["trace_id"] == report["trace_id"], boundary
        assert boundary["facts"]["dependency_code"] == "collection_unavailable"
        assert boundary["facts"]["host_socket_path"] == str(host_path)
        owner_id, = boundary["causes"]
        owner = rpc(archive, "get", dict(report_id=owner_id))["header"]
        assert owner["component"] == "controlled-host" and owner["facts"] == dict(owner_marker="host"), owner
        assert owner["request_id"] == boundary["request_id"] and owner["trace_id"] != boundary["trace_id"]
        assert secret not in json.dumps([report, boundary, owner])
        print("PASS: Cron manual trigger context, Host identity, explicit cross-trace cause links and prompt exclusion", flush=True)
        read = rpc(archive, "get", dict(report_id=absent["report_id"]))["header"]
        assert read["operation"] == "read" and read["request_id"] == read_id
        assert read["facts"]["schedule_id"] == missing and read["facts"]["effects_uncertain"] is False
        print("PASS: Cron ordinary request operation, identity and selected schedule", flush=True)
        assert tick["facts"]["queue_id"] == queue and tick["facts"]["effects_uncertain"] is True
        assert "request_id" not in tick and tick["trace_id"] != report["trace_id"]
        tick_boundary = rpc(archive, "get", dict(report_id=tick["causes"][0]))["header"]
        assert tick_boundary["trace_id"] == tick["trace_id"] and tick_boundary["operation"] == "queue_append"
        tick_owner = rpc(archive, "get", dict(report_id=tick_boundary["causes"][0]))["header"]
        assert tick_owner["facts"] == dict(owner_marker="host")
        assert secret not in json.dumps([tick, tick_boundary, tick_owner, read])
        print("PASS: Cron background trigger schedule/Queue context, uncertainty and navigable owner link", flush=True)
    except Exception:
        for process in reversed(processes):
            stop(process)
        processes.clear()
        for log in logs:
            log.flush()
            print(pathlib.Path(log.name).read_text(errors="replace"), file=sys.stderr)
        listing = rpc(archive, "list", dict(limit=30))
        for report in listing["reports"]:
            print(rpc(archive, "get", dict(report_id=report["report_id"]))["header"], file=sys.stderr)
        raise
    finally:
        for process in reversed(processes):
            stop(process)
        for log in logs:
            log.close()


def broker(bins, archive, env, root, mode):
    path = root/(mode+".sock")
    trace = str(uuid.uuid4())
    request_id = str(uuid.uuid4())
    pending = b'{"protocol":"mrc-output","unfinished":"sentinel"}'
    oversized = b"x"*(131072+32)
    errors = []
    captured = []
    live = mode not in {"control-limit", "attach-limit"}
    reading = mode != "control-limit"

    def peer():
        try:
            connection, _ = listener.accept()
            with connection:
                connection.settimeout(5)
                request = json.loads(connection.makefile("rb").readline())
                captured.append(request)
                if not live:
                    connection.sendall(oversized)
                    return
                attached = dict(protocol="mrc-broker", version=request["version"], request_id=request["request_id"],
                                reply=dict(type="attached", target_id="fixture"))
                connection.sendall(encode(attached))
                if mode == "deadline":
                    # A normal bounded observation, not a malformed-record event.
                    assert connection.recv(1) == b""
                elif mode != "empty-eof":
                    connection.sendall(pending)
        except Exception as error:
            errors.append(error)

    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(path))
        listener.listen()
        listener.settimeout(10)
        worker = threading.Thread(target=peer)
        worker.start()
        request = dict(protocol="mrc-component", version=1, trace_id=trace, request_id=request_id,
                       operation="endpoint_read" if reading else "endpoint_list",
                       input=dict(target_id="fixture", limits=dict(duration_seconds=1,
                                  max_bytes=8 if mode == "byte-limit" else 4096, max_records=4)) if reading else {},
                       config=dict(broker_socket_path=str(path), timeout_seconds=2))
        try:
            result = subprocess.run([str(bins/"mrc-observe"), "--error-socket", str(archive), "--",
                                     str(bins/"mrc-broker-client"), "invoke"],
                                    input=encode(request), capture_output=True, env=env, timeout=10)
        finally:
            worker.join(timeout=6)
            assert not worker.is_alive(), "controlled peer did not settle"
        assert not errors, errors
    retained = headers(archive, trace)
    native = [r for r in retained if r["code"] == "dependency_rpc_failed"]
    if mode in {"empty-eof", "byte-limit", "deadline"}:
        assert result.returncode == 0 and not retained, (mode, result.stderr, retained)
        read = json.loads(result.stdout)["result"]["read"]
        assert read["end_reason"] == {"empty-eof":"disconnected", "byte-limit":"byte_limit", "deadline":"deadline"}[mode], read
        print("PASS: Broker normal", mode, "does not emit an error", flush=True)
        return
    report, = native
    assert report["request_id"] == request_id
    assert report["facts"]["service_request_id"] == captured[0]["request_id"]
    assert report["facts"]["phase"] == ("decode_live_output" if live else "validate_reply")
    if reading:
        assert report["facts"]["target_id"] == "fixture"
    metadata = rpc(archive, "get", dict(report_id=report["report_id"]))
    attachment, = metadata["attachments"]
    assert attachment["report_complete"] is True and attachment["valid"] is True, attachment
    assert attachment["end"]["source_complete"] is False, attachment
    assert attachment["end"]["ended_by"] == ("eof" if live else "source_limit"), attachment
    evidence = rpc(archive, "read_evidence", dict(report_id=report["report_id"], attachment="rejected_reply", offset=0, length=4096))
    observed = base64.b64decode(evidence["data_base64"], validate=True)
    if live:
        assert result.returncode == 0 and observed == pending, (result.stderr, observed)
        read = json.loads(result.stdout)["result"]["read"]
        assert read["end_reason"] == "malformed_record" and read["records"] == [], read
    else:
        assert result.returncode == 1 and observed == oversized[:4096], (result.returncode, result.stderr, observed)
    print("PASS: Broker", mode, "native observation and honest coverage retrieved from Error", flush=True)


def main():
    bins = pathlib.Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="mrc-cron-broker-archive-") as directory:
        root = pathlib.Path(directory)
        env = {k:v for k,v in os.environ.items() if not k.startswith(("MRC_ERROR_", "MRC_EMERGENCY_"))}
        env.update(HOME=str(root), XDG_CONFIG_HOME=str(root/"config"), XDG_STATE_HOME=str(root/"state"),
                   XDG_DATA_HOME=str(root/"data"))
        archive = root/"error.sock"
        with (root/"error.stderr").open("wb") as log:
            service = subprocess.Popen([str(bins/"mrc-error"), "serve", "--socket", str(archive),
                                        "--directory", str(root/"store")], env=env,
                                       stdout=subprocess.DEVNULL, stderr=log)
            try:
                wait_socket(service, archive)
                cron(bins, archive, env, root)
                for mode in ["partial-eof", "control-limit", "attach-limit", "empty-eof", "byte-limit", "deadline"]:
                    broker(bins, archive, env, root, mode)
            finally:
                stop(service)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--host-fixture":
        host_fixture(sys.argv[2])
    else:
        main()
