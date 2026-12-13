#!/usr/bin/env python3
"""Run -> real Turn -> local HTTP: call provenance survives replay expiry.

Pass a directory of already-built binaries. This fixture never builds bundles.
"""
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import threading
import time

invoke = runpy.run_path(str(Path(__file__).with_name("continuation-window.py")))["invoke"]


def check(bins, root):
    endpoint = lambda name: dict(command=str(bins/name), args=["invoke"])
    requests, failures, original_calls, originals = [], [], [], []

    class Peer(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            try:
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                requests.append(request)
                n = len(requests)
                items = request["input"]
                calls = [v for v in items if v.get("type") == "function_call"]
                outputs = [v for v in items if v.get("type") == "function_call_output"]
                assert [v["call_id"] for v in calls] == [v["call_id"] for v in outputs]
                assert len({v["call_id"] for v in calls}) == len(calls)
                private = [v["encrypted_content"] for v in items if "encrypted_content" in v]
                assert private == [f"private-{i}" for i in {1: [], 2: [1], 3: [2], 4: [1, 3], 5: [4]}[n]]
                if n == 2:
                    original_calls.extend(calls[:2])
                    originals.extend(json.loads(v["output"]) for v in outputs[:2])
                    assert not any(v.get("output_omitted") for v in originals)
                    assert "first tool output" in json.dumps(originals[0])
                    assert "second tool output" in json.dumps(originals[1])
                if n >= 3:
                    assert calls[:2] == original_calls
                    old = [json.loads(v["output"]) for v in outputs[:2]]
                    assert old[0]["output_omitted"] and old[0]["reference"]["retrieve_response"]
                    if n == 3:
                        assert old[1]["output_omitted"] and old[1]["reference"]["retrieve_response"]
                    for item in items:
                        if item.get("role") == "assistant":
                            assert "tool output" not in json.dumps(item)
                # Summary and encrypted-content expiry must also survive the real Turn adapter.
                summaries = [part["text"] for item in items if item.get("type") == "reasoning"
                             for part in item["summary"]]
                expected = {1: [], 2: [1], 3: [1, 2], 4: [1, 2, 3], 5: [3, 4]}[n]
                assert summaries == [f"summary-{i}" for i in expected]
                offered = {tool["name"] for group in request["tools"] if group["name"] == "mrc"
                           for tool in group["tools"]}
                assert ("run_continuations" in offered) == (n >= 3)
                planned = []
                if n == 1:
                    for word in ("first", "second"):
                        planned.append(dict(type="function_call", id=f"fc-{word}", call_id=word, name="exec",
                            arguments=json.dumps(dict(command=f"echo {word} >> ran; printf '{word} tool output'",
                                cwd=str(root), timeout_seconds=5, max_output_bytes=1024)), status="completed"))
                elif n == 2:
                    # No earlier item has left the one-item window yet.
                    planned = [dict(type="function_call", id="fc-advance", call_id="advance", name="exec",
                        arguments=json.dumps(dict(command="printf advance", cwd=str(root),
                            timeout_seconds=5, max_output_bytes=1024)), status="completed")]
                elif n in (3, 4):
                    planned = [dict(type="function_call", id=f"fc-local-{n}", call_id=f"local-{n}", name="run_continuations",
                        arguments=json.dumps(dict(action="replay" if n == 3 else "list", start=1, end=1)), status="completed")]
                else:
                    assert n == 5
                    planned = [dict(type="message", id=f"msg-{n}", role="assistant", status="completed",
                        content=[dict(type="output_text", text="provenance verified", annotations=[])])]
                output = [dict(type="reasoning", id=f"reasoning-{n}", encrypted_content=f"private-{n}",
                               summary=[dict(type="summary_text", text=f"summary-{n}")])] + planned
                event = dict(type="response.completed", response=dict(id=f"response-{n}", status="completed", output=output))
                body = ("data: " + json.dumps(event) + "\n\n").encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            except Exception as error:
                failures.append(repr(error))
                self.send_error(400)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Peer)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    socket = root/"gate.sock"
    gate_config = root/"gate.json"
    gate_config.write_text(json.dumps(dict(socket_path=str(socket),
        targets=dict(artifact=endpoint("mrc-artifact")), max_connections=8, max_timeout_seconds=120, exports=[])))
    gate = subprocess.Popen([str(bins/"mrc-runtime-gate"), "serve", "--config", str(gate_config)],
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    try:
        for _ in range(100):
            if socket.exists():
                break
            assert gate.poll() is None, "fixture Gate exited"
            time.sleep(.02)
        else:
            raise AssertionError("fixture Gate did not listen")
        config = dict(credentials=dict(type="snapshot", access_token="synthetic", expires_at=9999999999),
            settings=dict(model="fixture", instructions="", reasoning_effort="none", reasoning_summary="none", reasoning_context="current_turn"),
            turn_endpoint=endpoint("mrc-turn"), response_url=f"http://127.0.0.1:{server.server_port}/",
            execute_endpoint=endpoint("mrc-execute"), tool_binaries=[str(bins/"mrc-tool-exec"), str(bins/"mrc-tool-artifact")],
            runtime=dict(gate_sockets=dict(artifact=str(socket))), artifact=dict(binary=str(bins/"mrc-artifact"), store_root=str(root/"store")),
            max_turns=5, tool_result_bytes=1, reasoning_summary_window=2, encrypted_reasoning_window=1, include_evidence=True)
        result = invoke(bins/"mrc-run", "run", dict(history=[], items=[dict(type="message", message=dict(role="user", content="fixture"))]), config)
        assert not failures, failures
        assert len(requests) == 5 and result["result_complete"]
        assert result["texts"][-1] == "provenance verified"
        assert (root/"ran").read_text().splitlines() == ["first", "second"]
        assert not any(f"private-{i}" in json.dumps(result) for i in range(1, 6))
        print("PASS real Turn adapter: paired calls/results, full plus Artifact reference, one-shot recall, no duplicate execution")
    finally:
        gate.terminate()
        gate.communicate(timeout=10)
        server.shutdown()
        server.server_close()
        worker.join(timeout=5)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="mrc-provenance-") as work:
        check(Path(sys.argv[1]).resolve(), Path(work))
