#!/usr/bin/env python3
"""Public executable/socket acceptance for Queue -> Gate -> tool -> Execute -> Run.
Usage: runtime_chain.py /absolute/shared-target/debug
Uses only synthetic credentials and temporary, private files/services.
A platform inability to create AF_UNIX is a visible failure, never a passing skip.
"""
import json, os, pathlib, socket, subprocess, sys, tempfile, time, uuid
from error_chain import rpc


def wait_socket(process, path):
    deadline = time.monotonic() + 10
    while not path.exists():
        assert process.poll() is None, "service exited during startup"
        assert time.monotonic() < deadline, "service startup deadline"
        time.sleep(.01)


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=15)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
            raise AssertionError("owned service shutdown deadline")


def main():
    binaries = pathlib.Path(sys.argv[1]).resolve()
    for name in ["mrc-error", "mrc-observe", "mrc-runtime-gate", "mrc-queue", "mrc-tool-queue", "mrc-execute", "mrc-runtime-invoke", "mrc-run"]:
        assert (binaries / name).is_file(), f"build current source first: {name}"
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM):
        pass
    with tempfile.TemporaryDirectory(prefix="mrc-chain-") as directory:
        root = pathlib.Path(directory)
        env = os.environ.copy()
        env.pop("MRC_ERROR_SOCKET", None)
        env["PATH"] = str(binaries) + os.pathsep + env.get("PATH", "")
        archive = root / "error.sock"
        service_log = (root / "error.stderr").open("wb")
        service = subprocess.Popen([str(binaries / "mrc-error"), "serve", "--socket", str(archive), "--directory", str(root / "store")], env=env, stdout=subprocess.DEVNULL, stderr=service_log)
        try:
            wait_socket(service, archive)
            turn = root / "turn.py"
            turn.write_text('''import json,sys
r=json.loads(sys.stdin.readline())
assert r['config']['credentials']['access_token']=='synthetic-secret-token'
assert not any(entry['type']=='tool_result' for entry in r['input']['context']), 'failed tool must stop progression'
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text='',calls=[dict(id='queue-read',name='queue_read',arguments={})],continuation={'opaque':'fixture'})))))
''')
            for missing in [False, True]:
                label = "spawn" if missing else "native"
                gate_socket = root / (label + ".sock")
                gate_config = root / (label + ".json")
                gate_config.write_text(json.dumps(dict(socket_path=str(gate_socket), targets={"queue": dict(command=str(root / "missing-queue") if missing else str(binaries / "mrc-queue"), args=["invoke"], cwd=None)}, max_connections=8, max_timeout_seconds=30, exports=[])))
                gate_log = (root / (label + ".stderr")).open("wb")
                gate = subprocess.Popen([str(binaries / "mrc-observe"), "--error-socket", str(archive), "--", str(binaries / "mrc-runtime-gate"), "serve", "--config", str(gate_config)], env=env, stdout=subprocess.DEVNULL, stderr=gate_log)
                try:
                    wait_socket(gate, gate_socket)
                    trace = str(uuid.uuid4())
                    tool = str(binaries / "mrc-tool-queue")
                    request = dict(protocol="mrc-component", version=1, trace_id=trace, request_id="external-root", operation="run", input=dict(history=[], items=[dict(type="message", message=dict(role="user", content="read queue"))]), config=dict(credentials=dict(type="snapshot", access_token="synthetic-secret-token", expires_at=9999999999), settings=dict(model="fixture", instructions="", reasoning_effort="none", reasoning_summary="none", reasoning_context="current_turn"), turn_endpoint=dict(command=sys.executable, args=[str(turn)]), execute_endpoint=dict(command=str(binaries / "mrc-execute"), args=["invoke"]), tool_binaries=[tool], tool_config={tool: dict(database_path=str(root / "absent-parent" / "queue.db"), goal="fixture")}, runtime=dict(gate_sockets={"queue": str(gate_socket)}), max_turns=2))
                    result = subprocess.run([str(binaries / "mrc-observe"), "--error-socket", str(archive), "--", str(binaries / "mrc-run"), "invoke"], input=json.dumps(request).encode() + b"\n", capture_output=True, env=env, timeout=45)
                    assert result.returncode == 1, (label, result.returncode, result.stdout, result.stderr)
                    product = json.loads(result.stdout)
                    assert product["result"]["result_complete"] is False
                    # Settle the long-lived root observer before enumerating its stream.
                    stop(gate)
                    reports = []
                    after = 0
                    while True:
                        page = rpc(archive, "list", dict(trace_id=trace, after=after, limit=2))
                        reports.extend(page["reports"])
                        if not page["reports"]:
                            break
                        after = page["next_after"]
                    headers = [rpc(archive, "get", dict(report_id=r["report_id"]))["header"] for r in reports]
                    assert len({r["report_id"] for r in headers}) == len(headers)
                    assert any(r["component"] == "mrc-run" for r in headers), headers
                    assert any(r["component"] == "mrc-tool-queue" for r in headers), headers
                    native = [r for r in headers if r["component"] == ("mrc-runtime-gate" if missing else "mrc-queue") and "native" in r["facts"]]
                    assert native, headers
                    if missing:
                        assert any(r["facts"]["native"].get("errno") == 2 for r in native), native
                    else:
                        assert len(native) == 1, native
                        assert native[0]["facts"]["native"]["primary_code"] == 14, native
                        assert native[0]["facts"]["database_path"] == str(root / "absent-parent" / "queue.db")
                    for header in headers:
                        assert "synthetic-secret-token" not in json.dumps(header)
                        if header["component"] not in {"mrc-runtime-gate", "mrc-queue"}:
                            assert "database_path" not in header["facts"], header
                        assert "stderr_base64" not in json.dumps(header)
                    # Every caller reference must resolve through the public service.
                    for header in headers:
                        for dependency in header.get("dependencies", []):
                            observation = rpc(archive, "get_observation", dict(observation_id=dependency["observation_id"]))
                            assert observation["descriptor"]["observer"]["instance_id"]
                finally:
                    stop(gate)
                    gate_log.close()
        finally:
            stop(service)
            service_log.close()
    print("PASS: full Queue/Gate/tool/Execute/Run failure chain, spawn failure, public retrieval and causal references")


if __name__ == "__main__":
    main()
