#!/usr/bin/env python3
"""Check the provider input produced by real Run, Turn, Execute and Artifact binaries."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import runpy
import sys
import tempfile
import threading

invoke = runpy.run_path(str(Path(__file__).with_name("continuation-window.py")))["invoke"]


def call(key, name, args):
    return dict(type="function_call", id=f"fc-{key}", status="completed", name=name,
                call_id=key, arguments=json.dumps(args, separators=(",", ":")))


def shell(root, key, padding=0):
    extra = " # " + "x"*padding if padding else ""
    return call(key, "exec", dict(command=f"echo {key} >> ran; printf result-{key}"+extra,
                                  cwd=str(root), max_output_bytes=1024))


def run(bins, batches, **overrides):
    def endpoint(name):
        return dict(command=str(bins/name), args=["invoke"])

    responses = batches + [[dict(type="message", role="assistant", id="done", status="completed",
                                 content=[dict(type="output_text", text="done", annotations=[])])]]
    requests = []

    class Peer(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            n = len(requests)
            if n > len(responses):
                self.send_error(400)
                return
            event = dict(type="response.completed",
                         response=dict(id=f"response-{n}", status="completed", output=responses[n-1]))
            data = ("data: " + json.dumps(event) + "\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    with ThreadingHTTPServer(("127.0.0.1", 0), Peer) as server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            config = dict(credentials=dict(type="snapshot", access_token="synthetic", expires_at=4102444800),
                          settings=dict(model="fixture", instructions="", reasoning_effort="none",
                                        reasoning_summary="none", reasoning_context="current_turn"),
                          turn_endpoint=endpoint("mrc-turn"), response_url=f"http://127.0.0.1:{server.server_port}/",
                          execute_endpoint=endpoint("mrc-execute"), tool_binaries=[str(bins/"mrc-tool-exec")],
                          max_turns=len(responses), return_context=True, **overrides)
            result = invoke(bins/"mrc-run", "run", dict(history=[], items=[
                dict(type="message", message=dict(role="user", content="fixture"))]), config)
        finally:
            server.shutdown()
            worker.join(timeout=5)

    assert result["result_complete"] and result["texts"][-1] == "done"
    assert len(requests) == len(responses)
    return result, requests


def check(bins, root, result_budget):
    db = dict(database_path=str(root/"state.sqlite"))
    invoke(bins/"mrc-state", "database_init", dict(create_only=True), db)
    first = [shell(root, k, 3000 if k == "b" else 0) for k in "abc"]
    later = shell(root, "d")
    batches = [first, [later], [call("r", "run_continuations", dict(action="replay", start=1))],
               [call("l", "run_continuations", dict(action="list", start=1))]]
    result, requests = run(bins, batches, tool_call_bytes=1024, tool_interaction_window=3,
                           tool_result_bytes=result_budget,
                           artifact=dict(binary=str(bins/"mrc-artifact"), store_root=str(root/"store")),
                           recording=dict(state_endpoint=dict(command=str(bins/"mrc-state"), args=["invoke"]),
                                          **db, scope=dict(type="scoped", scope_id="test", expected_history_head=0)))
    assert (root/"ran").read_text().splitlines() == list("abcd")
    for n, (request, ids) in enumerate(zip(requests, ["", "abc", "bcd", "abcdr", "drl"]), 1):
        items = request["input"]
        calls = [v for v in items if v.get("type") == "function_call"]
        results = [v for v in items if v.get("type") == "function_call_output"]
        assert [v["call_id"] for v in calls] == [v["call_id"] for v in results] == list(ids)
        offered = {tool["name"] for group in request["tools"] if group["name"] == "mrc"
                   for tool in group["tools"]}
        assert ("run_continuations" in offered) == (n >= 3)
        if n == 2:
            assert calls == first  # The first presentation includes oversized b.
        elif n == 3:
            assert json.loads(calls[0]["arguments"]) == dict(arguments_omitted=True, reference=dict(turn=1))
            assert calls[0]["name"] == "exec" and calls[1:] == [first[2], later]
        elif n == 4:
            assert calls[:4] == first + [later]  # One request, in place, including the evicted pair.
        elif n == 5:
            assert json.loads(results[-1]["output"])["turns"][0]["calls"] == ["exec"]*3
        for output in results:
            value = json.loads(output["output"])
            if result_budget == 1 and n >= 3 and output != results[-1]:
                assert value["output_omitted"] and value["reference"]["retrieve_response"]
            else:
                assert "output_omitted" not in value
    assert result["recording"]["settlement_confirmed"]
    saved = invoke(bins/"mrc-state", "history_read",
                   dict(scope_id="test", after_ordinal=0, limit=1, include_evidence=False), db)
    for value in (saved["entries"][0]["conversation"], result["carry_forward"]["history"]):
        history = json.dumps(value)
        assert "arguments_omitted" not in history and "x"*3000 in history
        assert "result-a" in history


def defaults(bins, root):
    # No window settings. Exercise the shipped limits with two long commands.
    original = [shell(root, str(n), 44000 if n in (4, 5) else 0) for n in range(1, 130)]
    result, requests = run(bins, [original[:3], original[3:66], original[66:]])
    assert (root/"ran").read_text().splitlines() == [str(n) for n in range(1, 130)]
    assert "arguments_omitted" not in json.dumps(result["carry_forward"]["history"])
    fresh = [x for x in requests[2]["input"] if x.get("type") == "function_call"]
    assert fresh[-63:] == original[3:66]
    items = requests[3]["input"]
    calls = [x for x in items if x.get("type") == "function_call"]
    outputs = [x for x in items if x.get("type") == "function_call_output"]
    assert [int(x["call_id"]) for x in calls] == [int(x["call_id"]) for x in outputs] == list(range(2, 130))

    def size(entries):
        return sum(len(json.dumps(x, separators=(",", ":"), ensure_ascii=False).encode()) for x in entries)

    full = [x for x in calls if not json.loads(x["arguments"]).get("arguments_omitted")]
    assert full == original[-len(full):] and len(full) < len(calls)
    assert size(full) <= 65536 < size(original[-len(full)-1:])
    print(f"PASS  Defaults, {len(calls)} pairs ({len(full)} full calls), {size(original)} to {size(calls)} call bytes")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="mrc-129-") as directory:
        defaults(Path(sys.argv[1]).resolve(), Path(directory))
    for budget in (98304, 1):
        with tempfile.TemporaryDirectory(prefix="mrc-interactions-") as directory:
            check(Path(sys.argv[1]).resolve(), Path(directory), budget)
    print("PASS  Paired calls, independent result budgets, outer cutoff, one-shot recall and no repeat execution")
