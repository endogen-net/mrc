#!/usr/bin/env python3
"""Archive reconstruction at real Turn/provider and Gate/process boundaries.
Usage: runtime_boundaries.py /absolute/shared-target/debug
Private services, synthetic credentials, bounded loopback faults; no client output
is used to reconstruct a failure. Requires Linux for the escaped-pipe fixture.
"""
import base64
import http.server
import json
import os
import pathlib
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import uuid

from error_chain import rpc
from runtime_chain import stop, wait_socket

SECRET = "synthetic-boundary-secret"


def headers(archive, trace):
    found, after = [], 0
    while True:
        page = rpc(archive, "list", dict(trace_id=trace, after=after, limit=2))
        if not page["reports"]:
            return found
        found.extend(rpc(archive, "get", dict(report_id=r["report_id"]))["header"] for r in page["reports"])
        after = page["next_after"]


def provider(binaries, archive, env, mode, root):
    http_error = mode.startswith("http-body")
    stalled = mode.endswith(("timeout", "cancel"))
    cancelled = mode.endswith("cancel")
    pid_file = root / (mode + ".pid")
    fixture_errors = []
    body = (b"partial " + SECRET.encode() if http_error else
            b'data: {"type":"response.created","response":{"status":"in_progress","output":[]}}\n\n')

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            try:
                self.respond()
            except Exception as error:
                fixture_errors.append(error)

        def respond(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(400 if http_error else 200)
            self.send_header("Content-Type", "application/octet-stream" if http_error else "text/event-stream")
            self.send_header("Content-Length", str(len(body) + (100 if mode != "incomplete" else 0)))
            self.send_header("X-Request-Id", "provider-" + mode)
            self.send_header("Set-Cookie", SECRET)
            self.send_header("X-Secret-Echo", SECRET)
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(body)
            self.wfile.flush()
            if cancelled:
                # Signal only the owned Turn process, after its HTTP report is
                # visible through public archive retrieval, not after a sleep.
                deadline = time.monotonic() + 5
                while not any(r["code"] == "provider_request_rejected" for r in headers(archive, trace)):
                    assert time.monotonic() < deadline, "HTTP report was not retained before cancellation"
                    time.sleep(.01)
                os.kill(int(pid_file.read_text()), signal.SIGTERM)
            if stalled:
                self.connection.settimeout(12)
                assert self.connection.recv(1) == b"", "Turn did not close its local exchange"

        def log_message(self, *args):
            pass

    with http.server.HTTPServer(("127.0.0.1", 0), Handler) as server:
        server.timeout = 10
        worker = threading.Thread(target=server.handle_request)
        worker.start()
        trace = str(uuid.uuid4())
        request = dict(protocol="mrc-component", version=1, trace_id=trace, request_id=mode, operation="turn",
                       input=dict(context=[dict(type="message", message=dict(role="user", content="fixture"))]),
                       config=dict(response_url=f"http://127.0.0.1:{server.server_port}/responses",
                                   request_timeout_seconds=2 if mode.endswith("timeout") else 10,
                                   credentials=dict(access_token=SECRET, expires_at=9999999999),
                                   settings=dict(model="fixture", instructions="", reasoning_effort="low",
                                                 reasoning_summary="none", reasoning_context="current_turn")))
        try:
            command = [str(binaries / "mrc-turn"), "invoke"]
            if cancelled:
                launch = ("import os,pathlib,sys;pathlib.Path(sys.argv[1]).write_text(str(os.getpid()));"
                          "os.execv(sys.argv[2],sys.argv[2:])")
                command = [sys.executable, "-c", launch, str(pid_file), *command]
            result = subprocess.run([str(binaries / "mrc-observe"), "--error-socket", str(archive), "--",
                                     *command],
                                    input=json.dumps(request).encode() + b"\n", capture_output=True, env=env, timeout=20)
            # A received HTTP rejection remains a functional provider result;
            # stream failures without that response remain process failures.
            assert result.returncode == (0 if mode == "http-body" else 1), (mode, result.returncode, result.stdout, result.stderr)
        finally:
            worker.join(timeout=12)
            assert not worker.is_alive(), "provider fixture did not settle"
            assert not fixture_errors, fixture_errors

    retained = headers(archive, trace)
    assert retained and SECRET not in json.dumps(retained), retained
    terminal, = [r for r in retained if r.get("causes") and
                 (r["disposition"] == "terminal" or mode == "http-body" and r["code"] == "provider_request_rejected")]
    by_id = {r["report_id"]: r for r in retained}
    cause, = terminal["causes"]
    failure = by_id[cause]
    assert failure["facts"]["effects_uncertain"] is True, failure
    if stalled:
        assert terminal["code"] == failure["code"] == ("cancelled" if cancelled else "provider_timeout"), (terminal, failure)
        assert terminal["settlement"] == "uncertain", terminal
        facts = failure["facts"]
        assert facts["http_status"] == (400 if http_error else 200) and facts["attempt"] == 1, facts
        assert facts["headers"]["x-request-id"] == ["provider-" + mode], facts
        assert "set-cookie" not in facts["headers"] and "set-cookie" in facts["excluded_headers"]
        assert facts["headers"]["x-secret-echo"] == ["[credential omitted]"]
        assert facts["representation"] == "known credential bytes redacted"
        if http_error:
            original, = failure["related"]
            assert not failure.get("causes"), failure
            metadata = rpc(archive, "get", dict(report_id=original))
            assert metadata["header"]["code"] == "provider_request_rejected", metadata
            attachment, = metadata["attachments"]
            # Cancellation drops the writer. Retained partial bytes are not a
            # completed attachment, and no EOF or evidence_end is manufactured.
            assert attachment["report_complete"] is False and attachment["end"] is None, attachment
            evidence = rpc(archive, "read_evidence", dict(report_id=original, attachment="response_body", offset=0, length=4096))
            observed = base64.b64decode(evidence["data_base64"], validate=True)
            assert b"partial " in observed and SECRET.encode() not in observed, observed
        else:
            assert not failure.get("related"), failure
    elif mode == "http-body":
        assert terminal["code"] == "provider_request_rejected", terminal
        assert failure["code"] == "provider_stream_interrupted" and failure["facts"]["native"], failure
        original, = failure["related"]
        metadata = rpc(archive, "get", dict(report_id=original))
        assert metadata["header"]["facts"]["http_status"] == 400
        attachment, = metadata["attachments"]
        assert attachment["report_complete"] is True and attachment["valid"] is True, attachment
        assert attachment["end"]["source_complete"] is False and attachment["end"]["ended_by"] == "read_failure", attachment
        evidence = rpc(archive, "read_evidence", dict(report_id=original, attachment="response_body", offset=0, length=4096))
        observed = base64.b64decode(evidence["data_base64"], validate=True)
        assert SECRET.encode() not in observed and b"partial " in observed and b"[credential omitted]" in observed
    else:
        assert terminal["settlement"] == "uncertain", terminal
        assert failure["code"] == ("provider_stream_incomplete" if mode == "incomplete" else "provider_stream_interrupted")
        facts = failure["facts"]
        assert facts["http_status"] == 200 and facts["attempt"] == 1
        assert facts["headers"]["x-request-id"] == ["provider-" + mode]
        assert "set-cookie" not in facts["headers"] and "set-cookie" in facts["excluded_headers"]
        assert facts["headers"]["x-secret-echo"] == ["[credential omitted]"]
        assert facts["representation"] == "known credential bytes redacted"
        if mode == "interrupted":
            assert facts["native"], facts
    print("PASS: provider", mode, "reconstructed through public archive retrieval", flush=True)


def gate(binaries, archive, env, root):
    descendant = root / "escaped.pid"
    # An escaped descendant retains the pipes beyond Gate's ordinary cleanup
    # bound. The harness owns it, kills it explicitly, and checks it is not live.
    escaped = ("import os,sys,time,pathlib;sys.stdin.readline();pid=os.fork();"
               f"\nif pid==0:\n os.setsid();pathlib.Path({str(descendant)!r}).write_text(str(os.getpid()));time.sleep(30);os._exit(0)"
               "\ntime.sleep(30)\n")
    sleep = "import sys,time;sys.stdin.readline();sys.stderr.write('native stderr sentinel\\n');sys.stderr.flush();time.sleep(30)"
    gate_socket = root / "gate.sock"
    config = root / "gate.json"
    config.write_text(json.dumps(dict(socket_path=str(gate_socket), targets={
        "missing": dict(command=str(root / "absent"), args=[], cwd=None),
        "timeout": dict(command=sys.executable, args=["-c", sleep], cwd=None),
        "cleanup": dict(command=sys.executable, args=["-c", escaped], cwd=None)},
        max_connections=8, max_timeout_seconds=30, exports=[])))
    traces, replies = {}, {}
    with (root / "gate.stderr").open("wb") as log:
        process = subprocess.Popen([str(binaries / "mrc-observe"), "--error-socket", str(archive), "--",
                                    str(binaries / "mrc-runtime-gate"), "serve", "--config", str(config)],
                                   env=env, stdout=subprocess.DEVNULL, stderr=log)
        try:
            wait_socket(process, gate_socket)
            for target in ("missing", "timeout", "cleanup"):
                trace = traces[target] = str(uuid.uuid4())
                request = dict(protocol="mrc-runtime-gate", version=3, id=target, target=target, timeout_seconds=1,
                               request=dict(protocol="mrc-component", version=1, trace_id=trace,
                                            request_id="child-" + target, operation="fixture", input={}, config={}))
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
                    connection.settimeout(15)
                    connection.connect(str(gate_socket))
                    connection.sendall(json.dumps(request).encode() + b"\n")
                    with connection.makefile("rb") as reader:
                        replies[target] = json.loads(reader.readline(2 * 1024 * 1024))
        finally:
            if descendant.exists():
                pid = int(descendant.read_text())
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                deadline = time.monotonic() + 5
                while (pathlib.Path(f"/proc/{pid}/stat").exists() and
                       pathlib.Path(f"/proc/{pid}/stat").read_text().split(") ", 1)[1].split()[0] != "Z"):
                    assert time.monotonic() < deadline, "owned escaped fixture remains live"
                    time.sleep(.01)
            stop(process)

    for target, trace in traces.items():
        retained = headers(archive, trace)
        by_id = {r["report_id"]: r for r in retained}
        failure = replies[target]["failure"]
        current = by_id[failure["report_id"]]
        if target == "missing":
            assert current["code"] == "spawn_failed" and current["facts"]["native"]["errno"] == 2, current
            assert current["facts"].get("effects_uncertain", False) is False
            assert replies[target]["process"]["started"] is False
        else:
            assert failure["code"] == "timeout" and failure["effects_uncertain"] is True, failure
            chain = [current]
            while current.get("causes"):
                cause, = current["causes"]
                current = by_id[cause]
                chain.append(current)
            assert chain[-1]["code"] == "timeout", chain
            assert all(r["facts"]["effects_uncertain"] and r["facts"]["native"] for r in chain), chain
            dependency, = chain[-1]["dependencies"]
            observation = rpc(archive, "get_observation", dict(observation_id=dependency["observation_id"]))
            assert observation["settlement"]["process"]["started"] is True, observation
            if target == "cleanup":
                assert any(r["code"] == "settlement_uncertain" for r in chain[:-1]), chain
                assert observation["settlement"]["eof"] is False, observation
            else:
                raw = rpc(archive, "read_raw", dict(observation_id=dependency["observation_id"], offset=0, length=4096))
                assert base64.b64decode(raw["data_base64"], validate=True) == b"native stderr sentinel\n"
                assert observation["settlement"]["eof"] is True
        print("PASS: Gate", target, "native evidence and linked outcomes retrieved", flush=True)


def main():
    binaries = pathlib.Path(sys.argv[1]).resolve()
    for name in ("mrc-error", "mrc-observe", "mrc-turn", "mrc-runtime-gate"):
        assert (binaries / name).is_file(), f"build current source first: {name}"
    env = os.environ.copy()
    for name in ("MRC_ERROR_SOCKET", "MRC_ERROR_UPSTREAM"):
        env.pop(name, None)
    # Never place test emergency evidence in the user's store.
    with tempfile.TemporaryDirectory(prefix="mrc-boundaries-") as directory:
        root = pathlib.Path(directory)
        env["XDG_STATE_HOME"] = str(root / "state")
        archive = root / "error.sock"
        with (root / "error.stderr").open("wb") as log:
            service = subprocess.Popen([str(binaries / "mrc-error"), "serve", "--socket", str(archive),
                                        "--directory", str(root / "store")], env=env,
                                       stdout=subprocess.DEVNULL, stderr=log)
            try:
                wait_socket(service, archive)
                for mode in ("incomplete", "interrupted", "http-body", "stream-timeout", "http-body-timeout", "http-body-cancel"):
                    provider(binaries, archive, env, mode, root)
                gate(binaries, archive, env, root)
            finally:
                stop(service)
    print("PASS: nine runtime boundary archive scenarios")


if __name__ == "__main__":
    main()
