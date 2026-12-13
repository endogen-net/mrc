#!/usr/bin/env python3
"""Exercise State selections, native file receipts and the optional Git writer offline."""
from pathlib import Path
import base64
import hashlib
import json
import subprocess
import sys
import tempfile

BINS = Path(sys.argv[1]).resolve()
TRACE = "12345678-1234-4234-8234-123456789abc"


def invoke(binary, op, args, config, *, fail=False, capture=None):
    request = dict(protocol="mrc-component", version=1, operation=op, trace_id=TRACE,
                   request_id="fixture", input=args, config=config)
    run = subprocess.run([BINS/binary, "invoke"], input=json.dumps(request)+"\n",
                         text=True, capture_output=True, timeout=30)
    if fail:
        assert run.returncode != 0, op
        return
    assert run.returncode == 0, (op, run.stderr[-1200:])
    frames = [json.loads(line) for line in run.stdout.splitlines()]
    if capture is not None:
        capture.extend(frames[:-1])
    product = frames[-1]
    assert product["trace_id"] == TRACE and product["request_id"] == "fixture"
    return product["result"]


def git_writer(temp):
    repo = temp/"repo"
    repo.mkdir()
    subprocess.run(["git", "init", "-q", repo], check=True)
    (repo/"sub").mkdir()
    (repo/"old name").write_text("unchanged\n")
    (repo/"one").write_text("a\n")
    (repo/"unrelated").write_text("local work\n")
    patch = temp/"input.patch"
    data = (b"diff --git a/one b/one\n--- a/one\n+++ b/one\n@@ -1 +1 @@\n-a\n+b\n"
            b"diff --git a/old name b/new name\nsimilarity index 100%\n"
            b"rename from old name\nrename to new name\n")
    patch.write_bytes(data)
    sha = hashlib.sha256(data).hexdigest()
    reader, writer = "mrc-tool-git", "mrc-tool-git-apply"
    def apply(mode, config=None, **extra):
        return invoke(writer, "git_apply", dict(patch_path=str(patch), mode=mode, **extra),
                      config or dict(cwd=str(repo)))
    assert {r["name"] for r in invoke(reader, "describe_tools", {}, {})["tools"]} == {
        "git_diff", "git_log", "git_status"}
    assert [r["name"] for r in invoke(writer, "describe_tools", {}, {})["tools"]] == ["git_apply"]
    invoke(reader, "git_apply", dict(patch_path=str(patch), mode="apply"),
           dict(cwd=str(repo)), fail=True)
    checked = apply("check")
    assert checked["exit_code"] == 0 and checked["patch_sha256"] == sha, checked
    assert apply("apply", expected_sha256="0"*64)["is_error"]
    assert apply("apply", cwd=str(repo/"sub"))["is_error"]
    invoke(writer, "git_apply", dict(mode="apply", patch_path=str(patch)),
           dict(cwd=str(repo), capture_directory=str(temp/"missing")), fail=True)
    assert (repo/"one").read_bytes() == b"a\n" and (repo/"old name").exists()
    cfg = dict(workdir=str(repo), paths=[str(BINS/reader), str(BINS/writer)], capture=True)
    frames = []
    executed = invoke("mrc-execute", "execute", dict(calls=[dict(
        id="g1", name="git_apply", arguments=dict(mode="apply", patch_path=str(patch),
                                                   expected_sha256=sha))]), cfg, capture=frames)
    delivery = executed["batch"]["results"][0]["delivery"]
    report = delivery["output"]
    assert report["exit_code"] == 0 and report["patch_sha256"] == sha, report
    assert {r["path"] for r in report["paths"]} == {"one", "new name"}, report
    assert (repo/"one").read_bytes() == b"b\n" and (repo/"new name").exists()
    assert not (repo/"old name").exists()
    assert (repo/"unrelated").read_text() == "local work\n"
    assert apply("apply")["exit_code"] != 0
    pieces = [f for f in frames if f.get("path", "").endswith("/output/submitted.patch")]
    assert pieces and pieces[-1]["eof"], [list(f) for f in frames[:3]]
    assert b"".join(base64.b64decode(f["data"]) for f in pieces) == data
    patch.unlink()
    return report


def selection(temp, report):
    def state(op, fail=False, **args):
        return invoke("mrc-state", op, args, dict(database_path=str(temp/"state.db")), fail=fail)
    state("database_init")
    rec = state("interaction_record", scope_id="test", expected_history_head=0, input=[], execution={})
    key = rec["interaction"]["id"]
    def page(**kwargs):
        return state("interaction_calls", query=kwargs)
    def turn(*names):
        output = [dict(type="function_call", call_id=i, name=n,
                       arguments=json.dumps(dict(command="marker "+i))) for i, n in names]
        return dict(kind="continuation", provider="openai_responses",
                    data=dict(version=1, provider="openai_responses", output=output))
    def result(i, output):
        return dict(kind="tool_result", call_id=i, result=dict(output=output), recorded_at_ms=8000)
    def mutation(previous, current, action):
        return dict(applied=[dict(path="/file", operation=action, previous_sha256=previous,
                                  sha256=current, bytes=None)], unapplied=[], unchanged=[],
                    durability_unconfirmed=[], cleanup_pending=[])
    def read(start, count, sha):
        return dict(path="/file", sha256=sha, bytes=20, content="x\n"*count, offset=start,
                    lines_returned=count, total_lines=10, eof=False)
    a, b = "a"*64, "b"*64
    rows = [turn(("c1", "exec"), ("c2", "edit")), result("c2", mutation(b, a, "replaced")),
            result("c1", dict(exit_code=101)), turn(("c3", "apply_patch"), ("c4", "write")),
            result("c3", mutation(b, None, "deleted")), result("c4", mutation(None, a, "created")),
            turn(("c5", "read"), ("c6", "read"), ("c7", "read")), result("c5", read(1, 2, a)),
            result("c6", read(5, 2, a)), result("c7", read(3, 2, b)),
            turn(("c8", "git_apply"), ("c9", "git_apply")), result("c8", dict(report, mode="check")),
            result("c9", report), turn(("c10", "state_interaction_calls"))]
    def append(before, items):
        state("interaction_append", interaction_id=key, scope_id="test",
              expected_evidence_count=0, expected_conversation_count=before,
              conversation=items, evidence=[])
    append(0, rows)
    first = page(limit=1)
    assert first["entries"][0]["detail"]["exit_code"] == 101
    assert first["proposals"] == 10 and first["next_from"] == 2
    assert len(page()["entries"]) == 9
    assert page(interaction_id=key)["entries"][-1]["delivery"] == "missing"
    append(len(rows), [result("c10", {}), turn(("c1", "exec"))])
    frozen = dict(through_items=first["through_items"])
    assert len(page(**{"from":first["next_from"]}, **frozen)["entries"]) == 8
    assert page(interaction_id=key)["entries"][0]["delivery"] == "ambiguous"
    assert page(contains="marker c2", **frozen)["entries"][0]["number"] == 2
    assert page(call_id="c3", view="arguments", **frozen)["entries"][0]["detail"]["command"] == "marker c3"
    assert page(view="result", tool="exec", **frozen)["entries"][0]["recorded_at_ms"] == 8000
    changes = page(view="changes", **frozen)["entries"]
    assert [r["number"] for r in changes] == [2,3,4,9]
    assert changes[1]["detail"]["links"][0]["relation"] == "version_gap"
    assert changes[2]["detail"]["links"][0]["relation"] == "created_after_delete"
    assert changes[1]["detail"]["applied"][0]["operation"] == "deleted"
    assert changes[-1]["detail"]["git_reported"] == report["paths"]
    coverage = page(view="coverage", path="/file", **frozen)
    assert [v["lines"] for v in coverage["direct_reads_this_page"]] == [[[1,2],[5,6]],[[3,4]]]
    state("interaction_calls", fail=True, query=dict(scope_id="wrong", interaction_id=key))
    state("interaction_calls", fail=True, query=dict(limit=0))
    state("interaction_record", scope_id="test", expected_history_head=1, input=[], execution={})
    state("interaction_calls", fail=True, query={})
    assert page(interaction_id=key, **frozen)["entries"][0]["number"] == 1


def recorded_run(temp):
    # The fixture substitutes only the provider-facing Turn process.
    repo = temp/"worktree"
    repo.mkdir()
    subprocess.run(["git","init","-q",repo], check=True)
    state = dict(database_path=str(temp/"run.db"))
    invoke("mrc-state","database_init",{},state)
    patch = temp/"fixture.patch"
    content = b"diff --git a/local b/local\n--- a/local\n+++ b/local\n@@ -1 +1 @@\n-a\n+b\n"
    patch.write_bytes(content)
    turn = temp/"turn.py"
    turn.write_text(r'''
import json,sys
r=json.loads(sys.stdin.readline())
done=any(e["type"]=="tool_result" for e in r["input"]["context"])
calls=[] if done else [
    dict(id="make",name="write",arguments=dict(path="local",content="a\n")),
    dict(id="check",name="git_apply",arguments=dict(mode="check",patch_path=sys.argv[1])),
    dict(id="change",name="git_apply",arguments=dict(mode="apply",patch_path=sys.argv[1]))]
items=[dict(type="function_call",name=c["name"],status="completed",call_id=c["id"],
            arguments=json.dumps(c["arguments"])) for c in calls]
native=dict(version=1,provider="openai_responses",output=items)
turn=dict(text="done" if done else "",calls=calls,continuation=native)
print(json.dumps(dict(trace_id=r["trace_id"],protocol="mrc-component",version=1,
    request_id=r["request_id"],result=dict(result_complete=True,turn=turn))))
''')
    def endpoint(name):
        return dict(command=str(BINS/name),args=["invoke"])
    config = dict(credentials=dict(type="snapshot",access_token="fixture",expires_at=9999999999),
                  settings=dict(model="fixture",instructions="",reasoning_effort="none",
                                reasoning_summary="none",reasoning_context="current_turn"),
                  turn_endpoint=dict(command=sys.executable,args=[str(turn),str(patch)]),
                  execute_endpoint=endpoint("mrc-execute"),workdir=str(repo),
                  tool_binaries=[str(BINS/name) for name in ("mrc-tool-files","mrc-tool-git-apply")],
                  artifact=dict(binary=str(BINS/"mrc-artifact"),store_root=str(temp/"artifacts")),
                  recording=dict(state_endpoint=endpoint("mrc-state"),**state,
                                 scope=dict(type="scoped",scope_id="test",expected_history_head=0)),
                  max_turns=3)
    items=[dict(type="message",message=dict(role="user",content="fixture"))]
    completed=invoke("mrc-run","run",dict(history=[],items=items),config)
    iid=completed["recording"]["interaction_id"]
    assert (repo/"local").read_bytes()==b"b\n"
    patch.unlink()
    record=invoke("mrc-state","interaction_get",dict(interaction_id=iid,projection="conversation_v1",
                  include_evidence=False),state)["interaction"]
    facts=record["response"]["facts"]
    assert facts["reported_file_paths"]==1 and facts["workdir"]==str(repo)
    assert facts["trace_id"]==TRACE and not facts["incomplete"]
    # One real discovery followed by three calls with the same pinned catalogue.
    full=invoke("mrc-state","interaction_get",dict(interaction_id=iid,include_evidence=True),state)["interaction"]
    products=[e["data"]["product"]["result"] for e in full["evidence"] if e["source"]=="execute"]
    discovery=products[0]["discovery"]
    assert len(discovery["exchanges"])==2 and discovery["catalog"]["registrations"]
    assert {t["name"] for t in discovery["descriptions"]} >= {"write","git_apply"}
    assert all("discovery" not in p for p in products[1:])
    calls=[c for p in products[1:] for c in p["batch"]["results"]]
    assert [c["id"] for c in calls]==["make","check","change"]
    assert all(c["exchange"]["process"]["settled"] and c["delivery"] for c in calls)
    query=dict(interaction_id=iid,tool="git_apply")
    summary=invoke("mrc-state","interaction_calls",dict(query=query),state)["entries"]
    assert [(e["detail"]["mode"],e["detail"]["patch_path"],e["detail"]["exit_code"]) for e in summary] == [
        ("check",str(patch),0), ("apply",str(patch),0)]
    changes=invoke("mrc-state","interaction_calls",dict(query=dict(query,view="changes")),state)["entries"]
    assert [e["call_id"] for e in changes]==["change"]
    params=dict(interaction_id=iid,view="result",call_id="change")
    result=invoke("mrc-state","interaction_calls",dict(query=params),state)["entries"][0]
    assert result["number"]==3 and result["turn"]==1 and result["recorded_at_ms"]>0
    ref=result["detail"]["reference"]["retrieve_patch"]
    read=invoke("mrc-artifact","retrieve",{k:v for k,v in ref.items() if k!="store_root"},
                dict(store_root=ref["store_root"]))
    assert read["read_error"] is None and read["eof"]
    assert base64.b64decode(read["data"])==content


with tempfile.TemporaryDirectory() as root:
    root = Path(root)
    selection(root, git_writer(root))
    recorded_run(root)
print("Recorded operations, versioned reads, delete/recreate and Git writer passed.")
