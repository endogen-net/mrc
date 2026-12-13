#!/usr/bin/env python3
"""Exercise native replay, range lookup and State with a deterministic Turn subprocess."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid


def turn(directory):
    request = json.load(sys.stdin)
    number = request["input"]["origin"]["invocation"]
    context = request["input"]["context"]
    native = [item for entry in context if entry["type"] == "continuation"
              for item in entry["continuation"]["output"]]
    encrypted = [item["encrypted_content"] for item in native if item["type"] == "reasoning"]
    expected = {1: [], 2: [1], 3: [2], 4: [3], 5: [1, 2, 4], 6: [5]}[number]
    assert encrypted == [f"replay-private-{n}" for n in expected], (number, encrypted)
    native_ids = [item["call_id"] for item in native if item["type"] == "function_call"]
    outputs = [entry for entry in context if entry["type"] == "tool_result"]
    assert native_ids == [entry["id"] for entry in outputs]
    catalog = [tool["name"] for tool in request["input"]["tools"]]
    assert ("run_continuations" in catalog) == (number >= 3)
    calls = []
    if number in (1, 2, 5):
        calls = [dict(id=f"call-{number}", name="exec", arguments=dict(
            command=f"echo {number} >> ran", cwd=str(directory), timeout_seconds=5, max_output_bytes=1024))]
    elif number in (3, 4):
        if number == 4:
            assert outputs[-1]["output"]["turns"][0]["calls"] == ["exec"]
        calls = [dict(id=f"call-{number}", name="run_continuations", arguments=dict(
            action="list" if number == 3 else "replay", start=1, end=1 if number == 3 else 2))]
    text = "" if calls else "window verified"
    items = [dict(type="reasoning", summary=[dict(type="summary_text", text=f"visible-{number}")],
                  encrypted_content=f"replay-private-{number}")]
    for call in calls:
        items.append(dict(type="function_call", status="completed", call_id=call["id"],
                          name=call["name"], arguments=json.dumps(call["arguments"])))
    if not calls:
        items.append(dict(type="message", role="assistant", status="completed",
                          content=[dict(type="output_text", text=text)]))
    result = dict(result_complete=True, turn=dict(text=text, calls=calls, continuation=dict(
        version=1, provider="openai_responses", output=items)), provider_response=dict(output=items),
                  provider_events=[dict(type="response.output_item.done", item=items[0])])
    print(json.dumps(dict(protocol="mrc-component", version=1, trace_id=request["trace_id"],
                          request_id=request["request_id"], result=result)))


def invoke(binary, op, args, config):
    envelope = dict(protocol="mrc-component", version=1, trace_id=str(uuid.uuid4()),
                    request_id=str(uuid.uuid4()), operation=op, input=args, config=config)
    process = subprocess.run([binary, "invoke"], input=json.dumps(envelope)+"\n",
                             text=True, capture_output=True, timeout=90)
    assert process.returncode == 0, (op, process.stderr[-4000:])
    assert "replay-private-" not in process.stderr
    return json.loads(process.stdout)["result"]


def check(bins, root):
    endpoint = lambda name: dict(command=str(bins/name), args=["invoke"])
    db = dict(database_path=str(root/"state.sqlite"))
    state = bins/"mrc-state"
    invoke(state, "database_init", {"create_only": True}, db)
    config = dict(credentials=dict(type="snapshot", access_token="synthetic", expires_at=9999999999),
                  settings=dict(model="fixture", instructions="", reasoning_effort="none",
                                reasoning_summary="none", reasoning_context="current_turn"),
                  turn_endpoint=dict(command=sys.executable,args=[str(Path(__file__).resolve()),"turn",str(root)]),
                  execute_endpoint=endpoint("mrc-execute"), tool_binaries=[str(bins/"mrc-tool-exec")],
                  max_turns=6, assistant_message_window=1, reasoning_summary_window=1, encrypted_reasoning_window=1,
                  recording=dict(state_endpoint=endpoint("mrc-state"), **db,
                                 scope=dict(type="scoped",scope_id="scope",expected_history_head=0)),
                  include_evidence=True, return_context=True)
    result = invoke(bins/"mrc-run","run",dict(history=[],items=[
        dict(type="message",message=dict(role="user",content="fixture"))]),config)
    assert result["result_complete"] and result["turns"] == 6 and result["texts"][-1] == "window verified"
    assert result["recording"]["settlement_confirmed"]
    assert (root/"ran").read_text().splitlines() == ["1", "2", "5"]
    saved = invoke(state, "history_read", dict(scope_id="scope", after_ordinal=0, limit=1, include_evidence=True), db)
    for value in (result, saved):
        data = json.dumps(value)
        assert "replay-private-" not in data and "visible-1" in data
    print("PASS  Six turns, native one-shot recall, independent tool results, no repeated execution, readable State and carry-forward")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "turn":
        turn(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory(prefix="mrc-replay-") as work:
            check(Path(sys.argv[1]).resolve(), Path(work))
