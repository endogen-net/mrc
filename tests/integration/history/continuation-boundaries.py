#!/usr/bin/env python3
"""Disposable native Run regressions: real Turn provenance and synthetic recall limits."""
import base64
import http.server
import runpy
import json
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import uuid


def compact(value):
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False)


class Stats:
    def __init__(self, path):
        self.path, self.frames, self.errors, self.workers = path, [], [], []
        self.stop = threading.Event()
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(str(path))
        self.listener.listen(8)
        self.listener.settimeout(.1)
        self.thread = threading.Thread(target=self.accept)
        self.thread.start()

    def read(self, connection):
        try:
            with connection, connection.makefile("rb") as stream:
                for line in stream:
                    frame = json.loads(line)
                    if frame["surface"] == "run.stats":
                        self.frames.append(frame["values"][""])
        except Exception as error:
            self.errors.append(repr(error))

    def accept(self):
        while not self.stop.is_set():
            try:
                connection, _ = self.listener.accept()
            except socket.timeout:
                continue
            worker = threading.Thread(target=self.read, args=(connection,))
            self.workers.append(worker)
            worker.start()

    def finish(self):
        self.stop.set()
        self.thread.join()
        self.listener.close()
        for worker in self.workers:
            worker.join(timeout=10)
            assert not worker.is_alive()
        assert not self.errors, self.errors
        return sorted(self.frames, key=lambda value: value["turn"])


def call(id_, name, arguments):
    return dict(id=id_, name=name, arguments=arguments)


def exec_call(root, n):
    return call(f"exec-{n}", "exec", dict(command=f"echo {n} >> ran; printf output-{n}",
                                        cwd=str(root), max_output_bytes=1024))


def items(number, calls, text="", large=False):
    result = [dict(type="reasoning", id=f"r{number}", summary=[],
                   encrypted_content=f"private-{number}-" + ("x" * (2 * 1024 * 1024) if large else ""))]
    result.extend(dict(type="function_call", id=f"fc-{entry['id']}", status="completed",
                       call_id=entry["id"], name=entry["name"], arguments=compact(entry["arguments"])) for entry in calls)
    if text:
        result.append(dict(type="message", id=f"m{number}", role="assistant", status="completed",
                           content=[dict(type="output_text", text=text, annotations=[])]))
    return result


def run(bins, root, endpoint, max_turns, extra=None):
    stats = Stats(root / "stats.sock")
    config = dict(credentials=dict(type="snapshot", access_token="synthetic", expires_at=4102444800),
                  settings=dict(model="fixture", instructions="", reasoning_effort="none",
                                reasoning_summary="none", reasoning_context="current_turn"),
                  turn_endpoint=endpoint, execute_endpoint=dict(command=str(bins/"mrc-execute"), args=["invoke"]),
                  tool_binaries=[str(bins/"mrc-tool-exec")], max_turns=max_turns,
                  assistant_message_window=1, reasoning_summary_window=1, encrypted_reasoning_window=1, tool_result_bytes=1)
    config.update(extra or {})
    request = dict(protocol="mrc-component", version=1, trace_id=str(uuid.uuid4()), operation="run",
                   output_targets=[dict(id="stats", socket_path=str(stats.path),
                                        select=dict(kinds=["data"], components=["mrc-run"], surfaces=["run.stats"]))],
                   input=dict(history=[], items=[dict(type="message", message=dict(role="user", content="fixture"))]),
                   config=config)
    try:
        process = subprocess.run([bins/"mrc-run", "invoke"], input=compact(request)+"\n",
                                 text=True, capture_output=True, timeout=180)
    finally:
        frames = stats.finish()
    assert process.returncode == 0, (process.returncode, process.stderr[-8000:], process.stdout[-4000:])
    result = json.loads(process.stdout)["result"]
    assert result["result_complete"], result
    assert len(frames) == max_turns, [frame["turn"] for frame in frames]
    return result, frames


def synthetic(root, batch):
    request = json.load(sys.stdin)
    number = request["input"]["origin"]["invocation"]
    context = request["input"]["context"]
    native = [item for entry in context if entry["type"] == "continuation" for item in entry["continuation"]["output"]]
    replay = [item["encrypted_content"].split("-", 2)[1] for item in native if item["type"] == "reasoning"]
    expected = ([str(number-1)] if number > 1 else []) if number != 12 else ["1", "11"]
    assert replay == expected, (number, replay, expected)
    calls = []
    if number <= 9:
        calls = [exec_call(root, number)]
    elif number == 10:
        ranges = [(1, 4), (5, 8)] if batch else [(1, 8)]
        calls = [call(f"recall-{start}", "run_continuations", dict(action="replay", start=start, end=end)) for start, end in ranges]
        if batch:
            calls.insert(1, exec_call(root, 10))
    elif number == 11:
        results = [entry for entry in context if entry["type"] == "tool_result" and entry["id"].startswith("recall-")]
        assert len(results) == (2 if batch else 1)
        assert all(entry["output"]["is_error"] and entry["output"]["error"]["code"] == "continuation_recall_limit" for entry in results)
        calls = [call("smaller", "run_continuations", dict(action="replay", start=1, end=1))]
    text = "recall recovered" if number == 12 else ""
    native = items(number, calls, text, large=number <= 9)
    # Save only sizes and public counts; no large replay payload fixtures on disk.
    with (root/"seen").open("a") as output:
        output.write(compact(dict(turn=number, restored=1 if number==12 else 0,
                                  context_bytes=len(compact(context).encode()),
                                  continuation_bytes=sum(len(compact(entry).encode()) for entry in context if entry["type"]=="continuation")))+"\n")
    print(compact(dict(protocol="mrc-component", version=1, trace_id=request["trace_id"], request_id=request["request_id"],
                       result=dict(result_complete=True, turn=dict(text=text, calls=calls, continuation=dict(version=1, provider="openai_responses", output=native))))))


def recall_check(bins, root, batch):
    endpoint = dict(command=sys.executable, args=[str(Path(__file__).resolve()), "synthetic", str(root), "batch" if batch else "single"])
    invoke = runpy.run_path(str(Path(__file__).with_name("continuation-window.py")))["invoke"]
    state = bins / "mrc-state"
    db = dict(database_path=str(root / "state.sqlite"))
    invoke(state, "database_init", dict(create_only=True), db)
    recording = dict(state_endpoint=dict(command=str(state), args=["invoke"]), **db,
                     scope=dict(type="scoped", scope_id="scope", expected_history_head=0))
    store = root / "artifacts"
    artifact = dict(binary=str(bins / "mrc-artifact"), store_root=str(store))
    result, frames = run(bins, root, endpoint, 12, dict(recording=recording, artifact=artifact))
    assert result["recording"]["settlement_confirmed"]
    saved = invoke(state, "history_read", dict(scope_id="scope", after_ordinal=0, limit=1, include_evidence=False), db)
    conversation = saved["entries"][0]["conversation"]
    results = [v for v in conversation if v["kind"] == "tool_result"]
    assert len({v["call_id"] for v in results}) == len(results)
    by_id = {v["call_id"]: v["result"] for v in results}
    expected = ["recall-1", "recall-5"] if batch else ["recall-1"]
    for name in expected + ["smaller"]:
        body = by_id[name].copy()
        locator = body.pop("reference")["retrieve_response"]
        retained = invoke(bins / "mrc-artifact", "artifact_retrieve", locator, {})
        assert retained["eof"] and json.loads(base64.b64decode(retained["data"])) == body
        if name == "smaller":
            assert body["selected_for_next_request"] == [1, 1]
        else:
            assert body["is_error"] and body["error"]["code"] == "continuation_recall_limit"
            assert "selected_for_next_request" not in body
    # The entire store belongs to this one disposable test. Each local call
    # writes one response. A provisional success must leave no extra Artifact.
    assert len(list(store.rglob("run-tool/response.json"))) == len(expected) + 1
    assert result["texts"][-1] == "recall recovered"
    executed = list(range(1, 11 if batch else 10))
    assert (root/"ran").read_text().splitlines() == [str(n) for n in executed]
    assert set(by_id) == {f"exec-{n}" for n in executed} | set(expected) | {"smaller"}
    seen = [json.loads(line) for line in (root/"seen").read_text().splitlines()]
    for observed, frame in zip(seen, frames):
        assert frame["windows"]["recalled_turns"] == observed["restored"], frame
    print(f"PASS: {'combined batch' if batch else 'eight-turn'} oversized recall refused, smaller recall sent once, Run finished; stats reconcile")


def provenance_check(bins, root):
    seen, errors = [], []

    class Provider(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            seen.append(request)
            number = len(seen)
            try:
                native = request["input"]
                calls = [entry for entry in native if entry.get("type") == "function_call"]
                outputs = [entry for entry in native if entry.get("type") == "function_call_output"]
                assert [entry["call_id"] for entry in calls] == [entry["call_id"] for entry in outputs]
                assert len({entry["call_id"] for entry in calls}) == len(calls)
                if number >= 3:
                    assert "run_continuations" in {tool["name"] for group in request["tools"]
                                                   if group["name"] == "mrc" for tool in group["tools"]}
                    if number != 4:
                        assert not any(entry.get("encrypted_content") == "private-1-" for entry in native)
                    for n in [1,2]:
                        original = next(entry for entry in calls if entry["call_id"] == f"exec-{n}")
                        assert original["name"] == "exec" and json.loads(original["arguments"]) == exec_call(root,n)["arguments"]
                    # No old tool output impersonates assistant-authored text.
                    assert not any(entry.get("role")=="assistant" and "output-" in compact(entry) for entry in native)
                if number == 3:
                    assert json.loads(outputs[0]["output"])["output_omitted"]
                    assert json.loads(outputs[1]["output"])["reference"]["retrieve_response"]
                    assert not json.loads(outputs[2]["output"]).get("output_omitted")
                if number == 4:
                    assert sum(entry.get("encrypted_content")=="private-1-" for entry in native) == 1
                calls = {1:[exec_call(root,1),exec_call(root,2)], 2:[exec_call(root,3)],
                         3:[call("recall-first","run_continuations",dict(action="replay",start=1,end=1))],
                         4:[exec_call(root,4)], 5:[]}[number]
                output = items(number,calls,"provenance verified" if number==5 else "")
                response = dict(status="completed", output=output, usage=dict(input_tokens=2,output_tokens=1,total_tokens=3))
                body = ("data: "+compact(dict(type="response.completed",response=response))+"\n\n").encode()
            except Exception as error:
                errors.append(repr(error))
                self.send_error(400)
                return
            self.send_response(200)
            self.send_header("Content-Type","text/event-stream")
            self.send_header("Content-Length",str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = http.server.ThreadingHTTPServer(("127.0.0.1",0),Provider)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    wrapper = root/"turn.py"
    wrapper.write_text("import json,subprocess,sys\nr=json.load(sys.stdin);r['config']['response_url']=sys.argv[2]\np=subprocess.run([sys.argv[1],'invoke'],input=json.dumps(r)+'\\n',text=True)\nsys.exit(p.returncode)\n")
    endpoint = dict(command=sys.executable,args=[str(wrapper),str(bins/"mrc-turn"),f"http://127.0.0.1:{server.server_port}/"])
    try:
        result, frames = run(bins,root,endpoint,5,dict(
            artifact=dict(binary=str(bins/"mrc-artifact"),store_root=str(root/"artifacts"))))
    finally:
        server.shutdown()
        server.server_close()
        thread.join()
    assert not errors, errors
    assert result["texts"][-1] == "provenance verified"
    assert (root/"ran").read_text().splitlines() == ["1","2","3","4"]
    assert [frame["windows"]["recalled_turns"] for frame in frames] == [0,0,0,1,0]
    assert frames[2]["tool_result_window"]["referenced"]["items"] == 2
    assert frames[2]["tool_result_window"]["full"]["items"] == 1
    for frame in frames:
        body=frame["body"]
        assert body["total_bytes"] == sum(body[key] for key in ["tools_bytes","steering_bytes","calls_bytes","arguments_bytes","assistant_messages_bytes","summaries_bytes","encrypted_bytes","reasoning_fields_bytes","full_results_bytes","references_bytes","unavailable_bytes"])
    print("PASS: real Turn -> local HTTP input preserves native two-call provenance, mixed Artifact/full results, order, once-only recall/execution and reconciled bytes")


if __name__ == "__main__":
    if len(sys.argv)>2 and sys.argv[1]=="synthetic":
        synthetic(Path(sys.argv[2]),sys.argv[3]=="batch")
    else:
        bins=Path(sys.argv[1]).resolve()
        with tempfile.TemporaryDirectory(prefix="mrc-boundaries-") as work:
            root=Path(work)
            for name in ["provenance","single","batch"]:
                path=root/name
                path.mkdir()
                if name=="provenance": provenance_check(bins,path)
                else: recall_check(bins,path,name=="batch")
