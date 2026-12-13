#!/usr/bin/env python3
"""Exercise the installed component contracts in a temporary directory. No provider or user data."""
import argparse
import json
import runpy
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path


def run_owner(binary, request, ok=True):
    result = subprocess.run([binary, "invoke"], input=json.dumps(request) + "\n",
                            text=True, capture_output=True, timeout=40)
    if ok:
        assert result.returncode == 0, (binary, result.stderr[-4000:])
        return json.loads(result.stdout)["result"]
    assert result.returncode != 0, (binary, result.stdout)
    if result.stdout.strip():
        assert json.loads(result.stdout)["result"]["result_complete"] is False
    return [json.loads(line) for line in result.stderr.splitlines()]


def envelope(operation, args, config):
    return dict(protocol="mrc-component", version=1, trace_id=str(uuid.uuid4()),
                operation=operation, input=args, config=config)


def endpoint(path):
    return dict(command=str(path), args=["invoke"])


def fixture(kind, directory):
    request = json.load(sys.stdin)
    if kind == "auth":
        result = dict(account_id="selected-account", access_token="test-only", expires_at=int(time.time()) + 300)
    else:
        (directory / "turn-input").write_text(json.dumps(request["input"]))
        settings = request["config"]["settings"]
        assert "history_note" in settings["output_format"]["schema"]["required"]
        assert "Current investigation target: wizard" in settings["instructions"]
        text = json.dumps(dict(answer="Done", history_note="Asked for a test and received confirmation."))
        if (directory/"omit-note").exists():
            text = json.dumps(dict(answer="Answer without the required note"))
        output = [dict(type="message", id="msg", status="completed", role="assistant",
                       content=[dict(type="output_text", text=text, annotations=[])])]
        calls = []
        if (directory/"request-lookup").exists() and request["input"]["origin"]["invocation"] == 1:
            index = json.loads(request["input"]["context"][0]["message"]["content"].split("\n", 1)[1])
            row = index["interactions"][-1]
            args = dict(scope_id=index["scope_id"], interaction_id=row["id"], include_evidence=False)
            calls = [dict(id="lookup", name=index["read_interaction_with"], arguments=args)]
            output = [dict(type="function_call", id="lookup-wire", call_id="lookup", status="completed",
                           name=calls[0]["name"], arguments=json.dumps(args))]
            text = ""
        elif (directory/"request-lookup").exists():
            tools = [e for e in request["input"]["context"] if e["type"] == "tool_result"]
            assert len(tools) == 1 and tools[0]["id"] == "lookup"
            assert "prompt-5" in json.dumps(tools[0]["output"])
        result = dict(result_complete=True, turn=dict(text=text, calls=calls,
                      continuation=dict(version=1, provider="openai_responses", output=output)))
    print(json.dumps(dict(protocol="mrc-component", version=1, trace_id=request["trace_id"],
                          request_id=request["request_id"], result=result)))


def check(binaries, tmp, real_gate):
    def binary(owner):
        return binaries / ("mrc-" + owner)

    database = tmp / "state.sqlite"
    config = dict(database_path=str(database))

    def state(op, **args):
        return run_owner(binary("state"), envelope(op, args, config))

    def stub(kind):
        return dict(command=sys.executable, args=[str(Path(__file__).resolve()), "--fixture", kind, str(tmp)])

    assert state("database_init")["schema_version"] == 13
    ids = []
    for i in range(1, 8):
        prompt = f"prompt-{i}"
        answer = f"answer-{i}"
        # Large old rows must not consume the source budget for the compact index.
        execution = "x" * (128 * 1024)
        large = "retained-tool-body-" + "x" * (128 * 1024)
        conversation = [dict(kind="message", role="user", content=prompt),
                        dict(kind="message", role="developer", content=large),
                        dict(kind="reasoning", content=large),
                        dict(kind="tool_call", call_id="call", name="test", arguments=large),
                        dict(kind="tool_result", call_id="call", result=large),
                        dict(kind="continuation", provider="openai_responses", data=large),
                        dict(kind="message", role="assistant", content="intermediate-not-answer")]
        summary = dict(version=1, status="final", texts=[answer], turns=1, tool_calls_completed=0,
                       error=None, effects_uncertain=False)
        receipt = state("interaction_record", scope_id="scope", expected_history_head=i-1,
                        input=[dict(type="message", message=dict(role="user", content=prompt))],
                        execution=execution, settlement=dict(outcome="completed", conversation=conversation,
                        history_note=f"note-{i}" if i != 4 else None,
                        response=dict(run_id="00000000000000000000000000000000", output_delivery="not_attempted", summary=summary)))
        ids.append(receipt["interaction"]["id"])
    state_source = dict(endpoint=endpoint(binary("state")), config=config)
    ctx = dict(state=state_source, replay_format="openai_responses_v1", history_projection="conversation_v1",
               budget_bytes=64*1024, max_source_bytes=64*1024, history_page_size=1, max_history_interactions=2)
    window = dict(recent=2, notes=3, reader="state_interaction_get")
    context_input = dict(scope_id="scope", prompt="current", policies=[], window=window)
    result = run_owner(binary("context"), envelope("build", context_input, ctx))
    history = [item["message"]["content"] for item in result["input"]]
    assert history[1:] == ["prompt-6", "answer-6", "prompt-7", "answer-7", "current"], history
    index = json.loads(history[0].split("\n", 1)[1])
    assert [row["id"] for row in index["interactions"]] == ids[2:5]
    assert [row["history_note"] for row in index["interactions"]] == ["note-3", None, "note-5"]
    assert result["windows"]["recent"]["items"] == 2 and result["windows"]["notes"]["items"] == 3
    assert result["sources"]["history"]["after_ordinal"] == 5
    selected = dict(scope_id="scope", interaction_id=ids[3])
    small = state("interaction_get", **selected, projection="conversation_v1", include_evidence=False)
    assert small["projection"] == "conversation_v1" and "prompt-4" in json.dumps(small)
    assert len(json.dumps(small)) < 4096 and "retained-tool-body" not in json.dumps(small)
    assert "retained-tool-body" in json.dumps(state("interaction_get", **selected))
    assert state("interaction_get", scope_id="scope", interaction_id=ids[3])["interaction"]["input"][0]["message"]["content"] == "prompt-4"
    projected = state("history_read", scope_id="scope", after_ordinal=5, through_ordinal=7,
                      limit=1, include_evidence=False, projection="conversation_v1")
    assert projected["projection"] == "conversation_v1" and projected["next_after_ordinal"] == 6
    assert "retained-tool-body" not in json.dumps(projected)
    assert projected["entries"][0]["execution"] is None
    assert len(projected["entries"][0]["conversation"]) == 3  # user + omission-count markers
    assert result["replay"]["excluded_developer_messages"] == 2
    assert result["replay"]["excluded_readable_reasoning"] == 2
    full_read = state("history_read", scope_id="scope", after_ordinal=5, through_ordinal=7,
                      limit=1, include_evidence=False)
    assert "projection" not in full_read and "retained-tool-body" in json.dumps(full_read)
    assert full_read["next_after_ordinal"] == projected["next_after_ordinal"]
    assert state("interaction_get", scope_id="scope", interaction_id=ids[5], include_evidence=False)["interaction"]["conversation"] == full_read["entries"][0]["conversation"]
    assert not state("history_window", scope_id="different", after_ordinal=0, recent=2, notes=3)["notes"]
    # A full build still obeys its original limits; it cannot be substituted for the requested projection.
    original = dict(context_input)
    del original["window"]
    reports = run_owner(binary("context"), envelope("build", original, dict(ctx, max_source_bytes=2*1024*1024)), False)
    assert any(r["code"] == "history_limit" for r in reports), reports

    original_ctx = dict(ctx, max_source_bytes=2*1024*1024, max_history_interactions=10)
    full = run_owner(binary("context"), envelope("build", original, original_ctx))
    assert "windows" not in full and len(full["input"]) == 15
    assert full["input"][0]["message"]["content"] == "prompt-1"
    for recent, notes in [(0, 3), (2, 0)]:
        request = dict(context_input, window=dict(window, recent=recent, notes=notes))
        result = run_owner(binary("context"), envelope("build", request, ctx))
        assert result["windows"]["recent"]["items"] == recent
        assert result["windows"]["notes"]["items"] == notes

    template = Path(__file__).resolve().parents[3] / "tests/components/submit/fixtures/standalone.json"
    submission = json.loads(template.read_text())
    submission["input"].update(selection=dict(type="scoped", scope_id="scope"), overrides=dict(investigation_target="wizard"))
    runtime = submission["input"]["runtime"]["definition"]
    runtime.update(account="selected-account", auth_endpoint=stub("auth"), auth_directory=str(tmp),
                   run_endpoint=endpoint(binary("run")),
                   context=dict(endpoint=endpoint(binary("context")), config=ctx, policies=[],
                                history=dict(mode="windowed", recent=2, notes=3)),
                   recording=dict(state_endpoint=endpoint(binary("state")), database_path=str(database), timeout_seconds=10))
    execution = runtime["execution"]
    execution.update(turn_endpoint=stub("turn"), execute_endpoint=endpoint(binary("execute")))
    # Check Submit before recovery/recording and before any provider invocation.
    history_settings = runtime["context"].pop("history")
    failures = run_owner(binary("submit"), submission, False)
    runtime["context"]["history"] = history_settings
    assert any("history" in json.dumps(r["facts"]).lower() for r in failures), failures
    assert not (tmp/"turn-input").exists()
    tool = str(binary("tool-state"))
    definition = dict(tool_binaries=[tool], tool_config={tool:dict(state=config)})
    submission["input"]["inline_tool_profiles"] = [dict(name="state-family", definition=definition)]
    execution["runtime"] = dict(gate_sockets=dict(state=str(tmp/"gate.sock")))
    # Contradictory reader settings fail without contacting Turn or recording a
    # new interaction. No policy is silently overridden to make retrieval work.
    for overrides in [dict(max_tool_calls=0), dict(max_turns=1), dict(tool_choice="none"),
                      dict(tool_choice=dict(allowed=dict(mode="auto", tools=["other"]))),
                      dict(tool_choice=dict(function="other"))]:
        before = state("history_index", scope_id="scope", after_ordinal=0)["through_ordinal"]
        saved = json.loads(json.dumps(execution))
        for key, value in overrides.items():
            if key == "tool_choice":
                execution["settings"][key] = value
            else:
                execution[key] = value
        submission["trace_id"] = str(uuid.uuid4())
        reports = run_owner(binary("submit"), submission, False)
        assert any(r["code"] == "history_reader_unusable" for r in reports), reports
        assert not (tmp/"turn-input").exists()
        assert state("history_index", scope_id="scope", after_ordinal=0)["through_ordinal"] == before
        execution.clear()
        execution.update(saved)
    # The synthetic Turn asks for one older interaction over the real State tool and Gate.
    submission["trace_id"] = str(uuid.uuid4())
    if real_gate:
        (tmp/"request-lookup").touch()
        gate_class = runpy.run_path(str(Path(__file__).resolve().parents[1] / "runtime/runtime-gate.py"))["Gate"]
        gate = gate_class(binaries, tmp, {"state":endpoint(binary("state"))})
        try:
            complete = run_owner(binary("submit"), submission)
        finally:
            gate.close()
    else:
        complete = run_owner(binary("submit"), submission)
    assert complete["result_complete"] and complete["turns"] == (2 if real_gate else 1), complete
    assert 'prompt-6' in (tmp/"turn-input").read_text()
    stored = state("history_window", scope_id="scope", after_ordinal=7, recent=0, notes=1)
    assert stored["notes"][0]["history_note"] == "Asked for a test and received confirmation."
    # Keep the 64 KiB source limit even after the real lookup retained a large
    # tool result in the newest row. State's transfer projection excludes it.
    # Declare a different operation on the same binary. Real Execute discovery must stop Run.
    (tmp/"turn-input").unlink()
    definition["history_reader"] = dict(binary=tool, name="nonexistent_reader", database_path=str(database), scope_id="scope")
    submission["trace_id"] = str(uuid.uuid4())
    reports = run_owner(binary("submit"), submission, False)
    assert any(r["code"] == "history_reader_missing" for r in reports), reports
    assert not (tmp/"turn-input").exists()
    # A declared reader from the other environment must fail even when its name is valid.
    reader = definition["history_reader"]
    reader["name"] = "state_interaction_get"
    for field, wrong in [("database_path", str(tmp/"ordinary.sqlite")), ("scope_id", "ordinary")]:
        saved, reader[field] = reader[field], wrong
        submission["trace_id"] = str(uuid.uuid4())
        run_owner(binary("submit"), submission, False)
        assert not (tmp/"turn-input").exists()
        reader[field] = saved
    del definition["history_reader"]
    (tmp/"request-lookup").unlink(missing_ok=True)
    (tmp/"omit-note").touch()
    submission["trace_id"] = str(uuid.uuid4())
    reports = run_owner(binary("submit"), submission, False)
    assert any(r["code"] == "history_note_missing" for r in reports), reports
    assert (tmp/"turn-input").exists()


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--fixture":
        fixture(sys.argv[2], Path(sys.argv[3]))
    else:
        parser = argparse.ArgumentParser()
        parser.add_argument("--bin-dir", type=Path, required=True)
        parser.add_argument("--real-gate", action="store_true", help="also execute model-requested lookup over AF_UNIX")
        args = parser.parse_args()
        with tempfile.TemporaryDirectory() as directory:
            check(args.bin_dir.resolve(), Path(directory), args.real_gate)
        print("Interaction history windows, reference lookup, recording and fail-closed submission passed.")
