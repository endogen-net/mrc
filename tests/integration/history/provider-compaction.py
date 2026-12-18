#!/usr/bin/env python3
"""Exercise two provider compactions with real MRC binaries and a loopback Responses fixture.

Pass the directory of built binaries as the only argument. All state is disposable.
"""
import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import uuid


THRESHOLD = 2_000


def invoke(binary, operation, args, config, reject=False, trace=None):
    request = dict(protocol="mrc-component", version=1, trace_id=trace or str(uuid.uuid4()),
                   request_id=str(uuid.uuid4()), operation=operation, input=args, config=config)
    p = subprocess.run([binary, "invoke"], input=json.dumps(request)+"\n",
                       text=True, capture_output=True, timeout=90)
    for stream in (p.stdout, p.stderr):
        assert "cipher-fixture-" not in stream, "opaque provider data escaped the live request"
    if reject:
        assert p.returncode != 0 and "input_invalid" in p.stderr, (operation, p.stderr[-2000:])
        return
    assert p.returncode == 0, (operation, p.stderr[-4000:])
    return json.loads(p.stdout)["result"]


def call(key, name, args):
    return dict(type="function_call", id="fc-"+key, status="completed", name=name,
                namespace="mrc", call_id=key, arguments=json.dumps(args, separators=(",", ":")))


def responses(root):
    def shell(key, padding=0):
        # The first batch deliberately exceeds the former 64 KiB argument budget.
        command = f"echo {key} >> ran; printf result-{key}"
        if padding:
            command += " # " + "x"*padding
        return call(key, "exec", dict(command=command, cwd=str(root), max_output_bytes=1024, timeout_seconds=5))

    def reasoning(n):
        return dict(type="reasoning", id=f"rs-{n}", encrypted_content=f"cipher-fixture-reasoning-{n}",
                    summary=[dict(type="summary_text", text=f"visible-summary-{n}")])

    def compact(n):
        return dict(type="compaction", id=f"cmp-{n}", encrypted_content=f"cipher-fixture-compact-{n}")

    high = dict(type="configuration_update", reasoning=dict(effort="high"))
    return [
        [reasoning(1), shell("a", 35000), shell("b", 35000),
         call("effort", "set_reasoning_effort", dict(effort="high"))],
        [reasoning(2), shell("c")],
        [compact(1), high, reasoning(3), shell("d")],
        [reasoning(4), shell("e")],
        [compact(2), high, shell("f")],
        [dict(type="message", role="assistant", id="done", status="completed",
              content=[dict(type="output_text", text="compaction verified", annotations=[])])],
    ]


def exercise(bins, root, db, batches):
    def endpoint(name):
        return dict(command=str(bins/name), args=["invoke"])

    requests, live_reads = [], []
    trace = str(uuid.uuid4())

    class Peer(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            n = len(requests)
            if n > len(batches):
                self.send_error(400)
                return
            if n == 4:
                # The first call has already left the active request. The live
                # trace still names its recording without an interaction ID.
                query = dict(scope_id="test", call_id="a", view="result")
                try:
                    page = invoke(bins/"mrc-state", "interaction_calls", dict(query=query), db, trace=trace)
                    live_reads.extend(page["entries"])
                except Exception as error:
                    self.send_error(400)
                    raise AssertionError("live State lookup failed") from error
            items = batches[n-1]
            # One boundary uses only item events, the other only completed.output.
            events = []
            if n == 3:
                events = [dict(type="response.output_item.done", output_index=i, item=v)
                          for i, v in enumerate(items)]
                items = []
            events.append(dict(type="response.completed",
                               response=dict(id=f"response-{n}", status="completed", output=items)))
            body = "".join("data: "+json.dumps(event)+"\n\n" for event in events).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Peer) as server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            config = dict(credentials=dict(type="snapshot", access_token="synthetic", expires_at=4102444800),
                          settings=dict(model="fixture", instructions="fixture instructions", reasoning_effort="medium",
                                        reasoning_summary="detailed", reasoning_context="current_turn"),
                          turn_endpoint=endpoint("mrc-turn"), response_url=f"http://127.0.0.1:{server.server_port}/",
                          execute_endpoint=endpoint("mrc-execute"), tool_binaries=[str(bins/"mrc-tool-exec")],
                          recording=dict(state_endpoint=endpoint("mrc-state"), **db, timeout_seconds=30,
                                         scope=dict(type="scoped", scope_id="test", expected_history_head=0)),
                          artifact=dict(binary=str(bins/"mrc-artifact"), store_root=str(root/"artifacts")),
                          include_evidence=True, return_context=True, compact_threshold=THRESHOLD,
                          max_turns=len(batches))
            args = dict(history=[dict(type="message", message=dict(role="assistant", content="prior-answer"))],
                        items=[dict(type="message", message=dict(role="user", content="original-task"))])
            invoke(bins/"mrc-run", "run", args, dict(config, compact_threshold=999), reject=True)
            assert not requests
            result = invoke(bins/"mrc-run", "run", args, config, trace=trace)
        finally:
            server.shutdown()
            worker.join(timeout=5)
    assert len(requests) == len(batches)
    live, = live_reads
    assert live["call_id"] == "a" and live["delivery"] == "recorded"
    assert "result-a" in json.dumps(live["detail"])
    return result, requests


def check_requests(requests, batches):
    expected_ids = [[], ["a", "b", "effort"], ["a", "b", "effort", "c"], ["d"], ["d", "e"], ["f"]]
    for i, request in enumerate(requests):
        assert request["context_management"] == [dict(type="compaction", compact_threshold=THRESHOLD)]
        assert request["store"] is False and request["stream"] is True
        assert request["reasoning"]["effort"] == "medium"
        assert request["instructions"] == "fixture instructions"
        assert request["tools"] == requests[0]["tools"]
        offered = {t["name"] for group in request["tools"] if group["name"] == "mrc" for t in group["tools"]}
        assert "run_continuations" not in offered and {"exec", "set_reasoning_effort"} <= offered
        items = request["input"]
        updates = [v["reasoning"]["effort"] for v in items if v.get("type") == "configuration_update"]
        assert updates == (["high"] if i else []), (i, updates)
        # Ordinary requests append the complete native response to the exact previous prefix.
        # Each compaction replaces that prefix with its native suffix in original order.
        if i:
            prefix = [] if i in (3, 5) else requests[i-1]["input"]
            expected = prefix + batches[i-1]
            assert items[:len(expected)] == expected, i
        compactions = [v for v in items if v.get("type") == "compaction"]
        assert compactions == ([batches[4][0]] if i == 5 else [batches[2][0]] if i >= 3 else [])
        for text in ("prior-answer", "original-task"):
            assert json.dumps(items).count(text) == 1, (i, text)
        if i >= 3:
            restored = [v for v in items if v.get("role") == "assistant"
                        and str(v.get("content")).startswith("Earlier context for reference")]
            assert len(restored) == 1 and "original-task" in restored[0]["content"]
            assert "prior-answer" in restored[0]["content"]
            assert "result-a" not in json.dumps(items) and "visible-summary-1" not in json.dumps(items)
        calls = [v for v in items if v.get("type") == "function_call"]
        results = [v for v in items if v.get("type") == "function_call_output"]
        assert [v["call_id"] for v in calls] == [v["call_id"] for v in results] == expected_ids[i]
        for result in results:
            value = json.loads(result["output"])
            assert "output_omitted" not in value
            if result["call_id"] != "effort":
                assert "result-"+result["call_id"] in json.dumps(value)


def check_recording(bins, root, db, result):
    assert result["result_complete"] and result["turns"] == 6 and result["tool_calls_completed"] == 7
    assert result["texts"][-1] == "compaction verified"
    assert (root/"ran").read_text().splitlines() == list("abcdef")
    assert result["recording"]["settlement_confirmed"]
    iid = result["recording"]["interaction_id"]
    state = bins/"mrc-state"
    saved = invoke(state, "interaction_get", dict(interaction_id=iid, include_evidence=True), db)["interaction"]
    for history in (saved["conversation"], result["evidence"]["history"], result["carry_forward"]["history"]):
        data = json.dumps(history)
        assert "visible-summary-1" in data and "result-a" in data and "x"*35000 in data
        assert "arguments_omitted" not in data and "output_omitted" not in data
    # Look up the very first call after both compactions, then verify its actual saved response.
    query = dict(interaction_id=iid, call_id="a", view="result")
    row, = invoke(state, "interaction_calls", dict(query=query), db)["entries"]
    assert row["turn"] == 1 and row["number"] == 1 and row["delivery"] == "recorded"
    ref = row["detail"]["reference"]["retrieve_response"]
    read = invoke(bins/"mrc-artifact", "retrieve", {k:v for k,v in ref.items() if k != "store_root"},
                  dict(store_root=ref["store_root"]))
    assert read["read_error"] is None and b"result-a" in base64.b64decode(read["data"])


if __name__ == "__main__":
    binaries = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="mrc-compaction-") as work:
        root = Path(work)
        db = dict(database_path=str(root/"state.sqlite"))
        invoke(binaries/"mrc-state", "database_init", dict(create_only=True), db)
        batches = responses(root)
        result, requests = exercise(binaries, root, db, batches)
        check_requests(requests, batches)
        check_recording(binaries, root, db, result)
        print("PASS  Compaction, prefix stability, effort changes, exact execution, State and Artifact retrieval")
