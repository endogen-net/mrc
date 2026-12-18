#!/usr/bin/env python3
"""Exercise installed Scratch tools, real Run/Execute and Artifact/Gate in a temporary directory.
Usage: python3 tests/components/scratch/scratch.py /absolute/path/to/build/release/bin [--live-only|--fixes-only]
The Turn endpoint is a deterministic fixture. No account or running services are needed.
"""
import concurrent.futures
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import uuid

BINS = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else None
RUN = "mrc-run-scratch"
GOAL = "mrc-goal-scratch"
COMPARE = "mrc-tool-compare"
OWNER_SOCKET = None


def invoke(binary, op, args, config, **extra):
    req = dict(protocol="mrc-component", version=1, trace_id=str(uuid.uuid4()),
               request_id=str(uuid.uuid4()), operation=op, input=args, config=config, **extra)
    proc = subprocess.run([BINS / binary, "invoke"], input=json.dumps(req) + "\n",
                          capture_output=True, text=True, timeout=30)
    assert proc.returncode == 0, (op, proc.stderr[-2500:], proc.stdout[-2000:])
    product = json.loads(proc.stdout)
    assert (product["trace_id"], product["request_id"]) == (req["trace_id"], req["request_id"])
    return product["result"]


def binding(root, kind, run="run-A", goal="goal-A", turn=1, **rest):
    config = {"scratch": dict(kind=kind, run_id=run, goal_id=goal, turn=turn, call_id=str(uuid.uuid4()),
                            run_database=str(root / "run.db"), goal_database=str(root / "goal.db"), **rest)}
    if kind != "run":
        config["goal_scratch_gate"] = {"adapter_binary":str(BINS / "mrc-runtime-invoke"), "socket_path":str(OWNER_SOCKET)}
    return config


def storage(root):
    def run(op, args, **scope):
        return invoke(RUN, "run_scratch_" + op, args, binding(root, "run", **scope))

    def goal(op, args, **scope):
        return invoke(GOAL, "goal_scratch_" + op, args, binding(root, "goal", **scope))

    assert run("read", {}) == {"entries": []}
    assert goal("list", {})["total"] == 0
    assert not list(root.glob("*.db"))
    one = run("write", {"title":"Input", "body":"6"}, turn=11)
    two = run("write", {"title":"Result", "body":"36"}, turn=11)
    run("revise", {"id":1, "expected_revision":1, "title":"Input", "body":"7"}, turn=11)
    assert run("read", {"id":1, "pad_revision":two["pad_revision"]})["body"] == "6"
    assert run("read", {"id":1, "turn":11})["body"] == "7"
    revised = run("read", {"id":1})
    assert revised["created_turn"] == 11 and revised["revision"] == 2
    assert run("retire", {"id":1, "expected_revision":1})["is_error"]
    assert run("write", {"run_id":"untrusted", "title":"x", "body":"x"})["is_error"]
    run("retire", {"id":1, "expected_revision":2}, turn=12)
    assert [r["id"] for r in run("read", {})["entries"]] == [two["id"]]
    assert [r["revision"] for r in run("history", {"id":one["id"]})["revisions"]] == [3,2,1]
    run("revise", {"id":2,"expected_revision":1,"title":"Updated title"}, turn=13)
    assert run("read", {"id":2})["body"] == "36"
    assert run("read", {}, run="run-B")["entries"] == []

    original = {"title":"Broker route", "summary":"Check the receiver", "body":"server-raven"}
    cfg = binding(root, "goal")
    receipt = invoke(GOAL, "goal_scratch_write", original, cfg)
    assert invoke(GOAL, "goal_scratch_write", original, cfg) == receipt
    changes = {"id":receipt["id"], "expected_revision":1, **original}
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        replies = list(pool.map(lambda text: goal("revise", {**changes, "summary":text}), ("A","B")))
    assert sum(r.get("is_error", False) for r in replies) == 1
    for i in range(20):
        goal("write", {"title":f"Visual {i}".ljust(160,"a"), "summary":"s"*480, "body":"theme"})
    index = goal("list", {}, index=True)
    assert len(index["entries"]) == 16 < index["total"]
    assert len(json.dumps(index["entries"], separators=(",",":"), ensure_ascii=False).encode()) > 3950
    assert all("body" not in entry for entry in index["entries"])
    hits = goal("search", {"query":"raven receiver"}, run="run-B")
    assert hits["total"] == 0  # Receiver was replaced in the current revision.
    assert goal("search", {"query":"server-raven"}, run="run-B")["entries"][0]["id"] == receipt["id"]
    assert goal("list", {}, goal="goal-B")["total"] == 0
    with sqlite3.connect(root / "goal.db") as db:
        assert db.execute("SELECT count(*) FROM scratch_text WHERE value='server-raven'").fetchone() == (1,)

    cfg = binding(root, "compare")
    left = {"scratch":{"pad":"run","id":1,"revision":1}}
    right = {"scratch":{"pad":"run","id":1,"revision":2}}
    diff = invoke(COMPARE, "compare", {"left":left,"right":right}, cfg)
    assert not diff["equal_in_compared_ranges"] and diff["left_change"]["excerpt"] == "6"
    assert diff["right_change"]["excerpt"] == "7"
    for a,b,lo,hi in [("a\nb\nc\n","a\nB\nc\n",1,1), ("a\n","a\nb\n",0,1), ("a\nb\n","a\n",1,0)]:
        diff=invoke(COMPARE, "compare", {"left":{"text":a},"right":{"text":b}},cfg)
        assert [diff[x]["line_count"] for x in ("left_change","right_change")] == [lo,hi]
    print("PASS  Scratch history, same-Turn positions, conflicts, search, Compare and isolation")


def progress_updates(root):
    def config(turn=1, run="progress-fixture"):
        return binding(root, "run", run=run, turn=turn)

    def update(args, cfg=None):
        return invoke(RUN, "run_progress_update", args, cfg or config())

    def read(**args):
        return invoke(RUN, "run_scratch_read", args, config())

    def db_version():
        with sqlite3.connect(root / "run.db") as db:
            return db.execute("PRAGMA user_version").fetchone()[0]

    # storage() already wrote ordinary notes with the original schema.
    assert db_version() == 1
    marker = invoke(RUN, "run_scratch_write", {"title":"Run progress", "body":"ordinary note"}, config())
    assert update({})["is_error"]
    assert update({"prospect":""})["is_error"]
    assert db_version() == 1
    first_config = config(turn=2)
    first = update({"prospect":"Inspect the receiver"}, first_config)
    entry_id = first["id"]
    assert entry_id != marker["id"] and db_version() == 2
    assert invoke(RUN, "run_scratch_read", {"id":2}, binding(root,"run"))["body"] == "36"
    second = update({"progress":"Local receiver works"}, config(turn=3))
    assert second["id"] == entry_id and second["revision"] == 2
    assert read(id=entry_id)["prospect"] == "Inspect the receiver"
    assert read(id=entry_id, turn=2)["progress"] == ""
    assert update({"prospect":"Inspect the receiver"}, first_config) == first
    assert update({"progress":"", "prospect":"Inspect the receiver"}, first_config)["is_error"]
    assert invoke(RUN, "run_scratch_revise", {"id":entry_id,"expected_revision":2,"body":"other"}, config())["is_error"]

    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        replies = list(pool.map(lambda args: update(args, config(turn=4)),
                                ({"prospect":"Verify the remote route"}, {"progress":"Route found"})))
    assert sorted(reply["revision"] for reply in replies) == [3,4]
    active = read(id=entry_id)
    assert (active["progress"], active["prospect"]) == ("Route found", "Verify the remote route")
    assert "body" not in active and "summary" not in active

    cmp = binding(root, "compare", run="progress-fixture")
    ref = {"scratch":{"pad":"run","id":entry_id,"revision":1,"field":"prospect"}}
    assert invoke(COMPARE, "compare", {"left":ref,"right":{"text":"Inspect the receiver"}}, cmp)["equal_in_compared_ranges"]
    update({"prospect":""}, config(turn=5))
    assert read(id=entry_id)["progress"] == "Route found"
    cleared = update({"progress":""}, config(turn=6))
    assert [row["id"] for row in read()["entries"]] == [marker["id"]]
    assert read(id=entry_id, revision=cleared["revision"])["retired"]
    restored = update({"prospect":"Check once more"}, config(turn=7))
    assert restored["id"] == entry_id and restored["revision"] == 7
    assert read(id=entry_id, pad_revision=second["pad_revision"])["progress"] == "Local receiver works"
    revisions = invoke(RUN, "run_scratch_history", {"id":entry_id}, config())["revisions"]
    assert [row["revision"] for row in revisions] == list(range(7, 0, -1))
    assert invoke(RUN, "run_scratch_read", {}, config(run="next-run"))["entries"] == []
    # Prospect text counts toward the same pad budget as ordinary Run notes.
    full = config(run="budget")
    for number in range(3):
        receipt = invoke(RUN, "run_scratch_write", {"title":"n","body":"x"*16384}, config(run="budget"))
        assert receipt["id"] == number + 1
    assert update({"prospect":"y"*16384}, full)["is_error"]
    assert len(invoke(RUN, "run_scratch_read", {}, full)["entries"]) == 3
    assert update({"prospect":"Short route"}, full)["revision"] == 1
    print("PASS  Progress identity, revision history, independent edits, replay, migration and Run isolation")


def artifact(root):
    spec = importlib.util.spec_from_file_location("gate_fixture", Path(__file__).resolve().parents[2] / "integration/runtime/runtime-gate.py")
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    store = str(root / "artifacts")
    allocation = invoke("mrc-artifact","allocate",{},{ "store_root":store })
    (Path(allocation["directory"]) / "log").write_text("raven\nfinished\n")
    gate = fixture.Gate(BINS,root,{"artifact":{"command":str(BINS / "mrc-artifact"),"args":["invoke"],"cwd":None}})
    try:
        cfg=binding(root,"compare")
        cfg["artifact_gate"]={"adapter_binary":str(BINS / "mrc-runtime-invoke"),"socket_path":str(gate.socket)}
        ref={"store_root":store,"artifact_id":allocation["artifact_id"],"relative_path":"log","max_bytes":5}
        result=invoke(COMPARE,"compare",{"left":{"artifact":ref},"right":{"text":"raven"}},cfg)
        assert result["equal_in_compared_ranges"] and result["left_range"]["bytes"] == 5
        assert not result["left_range"]["eof"]
        ref["relative_path"]="absent"
        assert invoke(COMPARE,"compare",{"left":{"artifact":ref},"right":{"text":""}},cfg)["is_error"]
    finally:
        gate.close()
    print("PASS  Compare against bounded retained Artifact text through Runtime Gate")


TURN = """
import json, sys
r=json.loads(sys.stdin.readline())
idx=r['input']['origin']['invocation']
entries=r['input']['context']
notes=[e['message']['content'] for e in entries if e['type']=='message' and e['message']['role']=='assistant']
goal=[note for note in notes if note.startswith('Goal Scratch')]
scratch=[note for note in notes if note.startswith('Run Scratch')]
assert len(goal)==1 and 'Broker route' in goal[0] and 'server-raven' not in goal[0]
compact=sys.argv[1]=='compact'
if idx==1: assert not scratch
else:
 batches=[json.loads(note.split('\\n',1)[1]) for note in scratch]
 ids=[[item['id'] for item in batch] for batch in batches]
 assert ids==([[1,2]] if compact and idx==4 else [[1,2],[1],[2]][:idx-1]),ids
 assert 'Changes since' not in scratch[0]
 assert all('Changes since' in note for note in scratch[1:])
 current={item['id']:item for batch in batches for item in batch}
 regular, progress=current[1],current[2]
 assert regular['body']==('6' if idx==2 else '7')
 assert regular['created_turn']==1 and regular['turn']==min(idx-1,2)
 assert progress['id']==2 and progress['created_turn']==1
 assert progress['revision']==(2 if idx==4 else 1)
 assert progress['prospect']==('' if idx==4 else 'Check the value')
 assert progress['progress']==('Value checked' if idx==4 else '')
 assert 'body' not in progress and 'summary' not in progress
assert {'run_scratch_write','run_progress_update'} <= {t['name'] for t in r['input']['tools']}
calls=[]
if idx==1: calls=[dict(id='c1',name='run_scratch_write',arguments=dict(title='input',body='6')),
                  dict(id='p1',name='run_progress_update',arguments=dict(prospect='Check the value'))]
if idx==2: calls=[dict(id='c2',name='run_scratch_revise',arguments=dict(id=1,expected_revision=1,title='input',body='7'))]
if idx==3: calls=[dict(id='p2',name='run_progress_update',arguments=dict(progress='Value checked',prospect=''))]
base=dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'])
output=[dict(type='function_call',name=c['name'],call_id=c['id'],status='completed',
             arguments=json.dumps(c['arguments'])) for c in calls]
if compact and idx==3:
 output.insert(0,dict(type='compaction',encrypted_content='fixture-pad-checkpoint'))
if not calls:
 output=[dict(type='message',role='assistant',status='completed',content=[dict(type='output_text',text='VERIFIED')])]
print(json.dumps(dict(base,result=dict(result_complete=True,turn=dict(text='' if calls else 'VERIFIED',calls=calls,
 continuation=dict(version=1,provider='openai_responses',output=output))))))
"""


def run_rounds(root):
    # The latest index is bounded. Bring this note back into its recent set.
    invoke(GOAL,"goal_scratch_revise",{"id":1,"expected_revision":2,"title":"Broker route",
            "summary":"Check the independent receiver","body":"server-raven"},binding(root,"goal"))
    turn=root/"turn.py"
    turn.write_text(TURN)
    settings={"model":"fixture","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"}
    tools={str(BINS / binary):binding(root,kind) for binary,kind in [(RUN,"run"),(GOAL,"goal"),(COMPARE,"compare")]}
    config={"credentials":{"type":"snapshot","access_token":"synthetic","expires_at":9999999999},
            "settings":settings,"turn_endpoint":{"command":sys.executable,"args":[str(turn)]},
            "execute_endpoint":{"command":str(BINS / "mrc-execute"),"args":["invoke"]},
            "tool_binaries":list(tools),"tool_config":tools,"max_turns":4}
    for mode in ("append","compact"):
        config["turn_endpoint"]["args"]=[str(turn),mode]
        result=invoke("mrc-run","run",{"history":[],"items":[{"type":"message","message":{"role":"user","content":"fixture"}}]},config)
        assert "VERIFIED" in json.dumps(result), result
    print("PASS  Scratch changes append once and current Run and Goal views return after compaction")


def live_inspection(root):
    """Read fresh writes from the exact Run while its third tool is still blocked."""
    import select
    import shlex
    import socket
    import time
    from contextlib import ExitStack

    trace = str(uuid.uuid4())
    owner = root / "mail.sock"
    consumer = root / "reader.sock"
    started, release = root / "exec.started", root / "exec.release"
    count = root / "turn-count"
    shell = f"touch {shlex.quote(str(started))} && while test ! -f {shlex.quote(str(release))}; do sleep .05; done"
    body = "Retained body " * 800 + "END OF NOTE"
    calls = [
        {"id":"note","name":"run_scratch_write","arguments":{"title":"Live evidence","body":body}},
        {"id":"plan","name":"run_progress_update","arguments":{"progress":"Wrote the note","prospect":"Finish the tool"}},
        {"id":"wait","name":"exec","arguments":{"cwd":str(root),"command":shell,"max_output_bytes":1024,"timeout_seconds":45}},
    ]
    script = root / "live-turn.py"
    script.write_text(
        "import json,sys\nfrom pathlib import Path\n"
        "r=json.loads(sys.stdin.readline()); idx=r['input']['origin']['invocation']\n"
        "assert idx in (1,2), idx\n"
        f"with Path({str(count)!r}).open('a') as f: print(idx,file=f)\n"
        f"calls={calls!r} if idx==1 else []\n"
        "base={k:r[k] for k in ('protocol','version','trace_id','request_id')}\n"
        "print(json.dumps(dict(base,result=dict(result_complete=True,turn=dict(text='' if calls else 'FINISHED',"
        "calls=calls,continuation=dict(provider='fixture',output=[]))))))\n"
    )

    def mail(kind, **fields):
        request_id = str(uuid.uuid4())
        request = dict(protocol="mrc-mailbox",version=7,request_id=request_id,trace_id=trace,
                       command=dict(type=kind,**fields))
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(4)
            sock.connect(str(owner))
            sock.sendall(json.dumps(request).encode()+b"\n")
            with sock.makefile("rb") as reader:
                response=json.loads(reader.readline())
        assert (response["request_id"],response["trace_id"])==(request_id,trace)
        assert response["reply"]["type"]!="error", response["reply"]
        return response["reply"]

    with ExitStack() as stack:
        logs = stack.enter_context((root / "live-mail.log").open("w+"))
        service = stack.enter_context(subprocess.Popen(
            [BINS/"mrc-mailbox","--socket",owner,"--consumer-socket",consumer,"--lease-stdin"],
            stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=logs,text=True))
        stack.callback(service.stdin.close)
        assert select.select([service.stdout],[],[],10)[0], "Mailbox did not start"
        assert json.loads(service.stdout.readline())["type"]=="ready"
        mailbox = mail("create",instance_id=trace,component="run",set_id=None)["mailbox_id"]
        binding_ids = dict(mailbox_id=mailbox,instance_id=trace)
        def submit(op):
            submission = dict(**binding_ids,submission_id=str(uuid.uuid4()),interface="run",version=1)
            assert mail("submit",**submission,command={"type":op})["type"]=="accepted"
            return dict(**submission,operation=op)

        config = dict(credentials={"type":"snapshot","access_token":"synthetic","expires_at":9999999999},
            settings={"model":"fixture","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"},
            turn_endpoint={"command":sys.executable,"args":[str(script)]},
            execute_endpoint={"command":str(BINS/"mrc-execute"),"args":["invoke"]},
            tool_binaries=[str(BINS/RUN),str(BINS/"mrc-tool-exec")],
            tool_config={str(BINS/RUN):binding(root,"run")},max_turns=3)
        request = dict(protocol="mrc-component",version=1,trace_id=trace,request_id=str(uuid.uuid4()),
            operation="run",input={"history":[],"items":[{"type":"message","message":{"role":"user","content":"fixture"}}]},
            config=config,mailbox={"mailbox_id":mailbox,"invocation_id":trace,"socket_path":str(consumer)})
        err = stack.enter_context((root/"live-run.log").open("w+"))
        out = stack.enter_context((root/"live-run.json").open("w+"))
        run = stack.enter_context(subprocess.Popen([BINS/"mrc-run","invoke"],stdin=subprocess.PIPE,stdout=out,stderr=err,text=True))
        def stop_run():
            release.touch()
            if run.poll() is None:
                run.terminate()
                try:
                    run.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    run.kill()
        stack.callback(stop_run)
        run.stdin.write(json.dumps(request)+"\n")
        run.stdin.close()
        def until(predicate):
            deadline=time.monotonic()+15
            while not predicate():
                if run.poll() is not None or time.monotonic()>=deadline:
                    err.flush()
                    raise AssertionError((root/"live-run.log").read_text()[-2000:])
                time.sleep(.025)
        def inspect_pad():
            correlation=submit("scratch")
            def answered():
                observation=mail("observe",correlation=correlation,wait_ms=250)["observation"]
                assert observation["correlation"]==correlation and not observation["closed"]
                if observation["outcome"] is None:
                    return False
                assert observation["consumed"] and observation["response_promised"]
                assert observation["outcome"]["type"]=="result",observation
                view=observation["outcome"]["value"]
                assert view["status"]=="ready"
                note, progress=view["entries"]
                assert note["body"]==body and note["title"]=="Live evidence"
                assert progress["progress"]=="Wrote the note" and progress["prospect"]=="Finish the tool"
                return True
            until(answered)
            assert mail("release_submission",correlation=correlation)["type"]=="accepted"

        until(started.exists)
        inspect_pad()
        assert not release.exists() and count.read_text().splitlines()==["1"]
        submit("pause")
        release.touch()
        until(lambda: (mail("inspect",**binding_ids).get("position") or {}).get("paused") is True)
        inspect_pad()
        assert count.read_text().splitlines()==["1"]
        submit("resume")
        assert run.wait(timeout=20)==0, (root/"live-run.log").read_text()[-2000:]
        out.seek(0)
        assert "FINISHED" in out.read() and count.read_text().splitlines()==["1","2"]
    print("PASS  Live Run Scratch reads during the shell and while paused; exactly two model Turns")


if __name__=="__main__":
    if len(sys.argv) not in (2,3) or (len(sys.argv)==3 and sys.argv[2] not in ("--fixes-only","--live-only")):
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory(prefix="mrc-scratch-") as directory:
        root=Path(directory)
        os.environ.pop("MRC_ERROR_SOCKET",None)
        for key in ["XDG_DATA_HOME","XDG_STATE_HOME","XDG_CONFIG_HOME","XDG_RUNTIME_DIR"]:
            path=root/key
            path.mkdir(mode=0o700)
            os.environ[key]=str(path)
        if sys.argv[2:]==["--live-only"]:
            live_inspection(root)
            sys.exit(0)
        spec=importlib.util.spec_from_file_location("gate_fixture",Path(__file__).resolve().parents[2] / "integration/runtime/runtime-gate.py")
        fixture=importlib.util.module_from_spec(spec);spec.loader.exec_module(fixture)
        gate=fixture.Gate(BINS,root,{"goal_scratch":{"command":str(BINS/GOAL),"args":["invoke"],
            "config":{"scratch":{"owner":True,"goal_database":str(root/"goal.db")}}}},name="owner")
        OWNER_SOCKET=gate.socket
        try:
            if len(sys.argv)==3:
                spec=importlib.util.spec_from_file_location("scratch_fixes",Path(__file__).with_name("scratch_fixes.py"))
                checks=importlib.util.module_from_spec(spec);spec.loader.exec_module(checks)
                checks.checks(sys.modules[__name__],fixture,root)
            else:
                storage(root)
                progress_updates(root)
                artifact(root)
                run_rounds(root)
                live_inspection(root)
        finally:
            gate.close()
