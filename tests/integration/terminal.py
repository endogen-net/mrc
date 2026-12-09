#!/usr/bin/env python3
"""Real Run + Execute + tmux. No network, credentials or installed profile.

Run with a directory containing mrc-run, mrc-execute and mrc-tool-tmux.
Use --missing to exercise the optional dependency case without tmux.
"""
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import time
import uuid


def until(predicate, seconds=10):
    deadline = time.monotonic() + seconds
    while not predicate():
        if time.monotonic() > deadline:
            raise TimeoutError("terminal test condition did not settle")
        time.sleep(.05)


def provider(work, mode):
    # Synthetic Turn, reaching the actual tool exclusively through Run and Execute.
    r = json.load(sys.stdin)
    results = [e["output"]["output"] for e in r["input"]["context"] if e["type"] == "tool_result"]
    n = len(results)
    calls = []

    def call(op, **args):
        calls.append(dict(id=f"terminal-{n}", name="terminal_" + op, arguments=args))

    if not results:
        call("open")
    elif mode == "missing":
        assert results[0]["unavailable"] and not results[0]["ok"], results
    else:
        latest = results[-1]
        assert latest["ok"], latest
        handle = results[0]["terminal"]
        if n == 1:
            assert latest["status"] == "ready" and latest["exit_code"] is None
            call("write", terminal=handle, command='if test -n "$mrc_local"; then true; else mrc_local=retained; false; fi', wait_ms=2500)
        elif n == 2:
            assert latest["exit_code"] == 1, latest
            call("write", terminal=handle, command='printf "value=%s\\n" "$mrc_local"; read -r reply; printf "answer=%s\\n" "$reply"', wait_ms=150)
        elif n == 3:
            assert latest["status"] == "running" and latest["exit_code"] is None, latest
            call("write", terminal=handle, text="literal ; Enter", wait_ms=0)
        elif n == 4:
            call("write", terminal=handle, key="Enter", wait_ms=2500)
        elif n == 5:
            assert latest["exit_code"] == 0, latest
            call("read", terminal=handle, scrollback=20)
        elif n == 6:
            assert "value=retained" in latest["screen"] and "answer=literal ; Enter" in latest["screen"], latest
            call("list")
        elif n == 7:
            assert latest["terminals"] == [handle], latest
            call("open")
        elif n == 8:
            assert latest["terminal"] != handle
            call("close", terminal=latest["terminal"])
        elif n == 9:
            assert latest["closed"] == 1
            call("write", terminal=handle, command="sleep 60", wait_ms=100)
        else:
            assert latest["status"] == "running"
            (work / "info").write_text(json.dumps(results[0]))
            (work / "ready").touch()
            until(lambda: (work / "done").exists() or not work.exists(), 20)
    turn = dict(text="" if calls else "done", calls=calls, continuation={"opaque": "fixture"})
    print(json.dumps(dict(protocol="mrc-component", version=1, trace_id=r["trace_id"],
                          request_id=r["request_id"], result=dict(result_complete=True, turn=turn))))


def main(bins, missing):
    env = os.environ.copy()
    for name in ("TMUX", "TMUX_PANE", "TMUX_TMPDIR", "MRC_ERROR_SOCKET"):
        env.pop(name, None)
    if missing:
        env["PATH"] = "/no-mrc-test-binaries"
    elif not shutil.which("tmux"):
        raise SystemExit("Install tmux on this disposable Linux test host first.")
    goal = uuid.uuid4()
    socket = "mrc-g-" + goal.hex
    tool = str(bins / "mrc-tool-tmux")
    observer = None

    def tmux(*args):
        return sp.check_output(["tmux", "-L", socket, *args], env=env, text=True, timeout=5).strip()

    def waiting():
        return tmux("list-windows", "-t", "observe", "-F", "#{window_name}") == "waiting"

    try:
        for mode in (["missing"] if missing else ["finish", "finish", "cancel", "kill"]):
            with tempfile.TemporaryDirectory() as root:
                work = Path(root)
                config = dict(credentials=dict(type="snapshot", access_token="synthetic", expires_at=9999999999),
                              settings=dict(model="fixture", instructions="", reasoning_effort="none",
                                            reasoning_summary="none", reasoning_context="current_turn"),
                              turn_endpoint=dict(command=sys.executable, args=[str(Path(__file__).resolve()), "--turn", root, mode]),
                              execute_endpoint=dict(command=str(bins / "mrc-execute"), args=["invoke"]),
                              tool_binaries=[tool], tool_config={tool: dict(tmux=dict(goal_id=str(goal)))},
                              workdir=root, max_turns=15)
                request = dict(protocol="mrc-component", version=1, trace_id=str(uuid.uuid4()), operation="run",
                               input=dict(history=[], items=[dict(type="message", message=dict(role="user", content="test"))]),
                               config=config)
                with sp.Popen([bins / "mrc-run", "invoke"], stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.PIPE,
                              text=True, env=env) as run:
                    try:
                        run.stdin.write(json.dumps(request) + "\n")
                        run.stdin.close()
                        run.stdin = None
                        if not missing:
                            until(lambda: (work / "ready").exists() or run.poll() is not None, 35)
                            if run.poll() is not None:
                                raise AssertionError(run.communicate())
                            info = json.loads((work / "info").read_text())
                            assert info["attach"] == f"tmux -L {socket} attach -r -E -t observe"
                            if observer is None:
                                # Keep one read-only native control client attached across Runs.
                                observer = sp.Popen(["tmux", "-L", socket, "-C", "attach", "-r", "-E", "-t", "observe"],
                                                    stdin=sp.PIPE, stdout=sp.DEVNULL, env=env)
                            until(lambda: tmux("display-message", "-p", "-t", "observe:", "#{session_attached}") == "1")
                            assert observer.poll() is None
                            assert tmux("display-message", "-p", "-t", "observe:", "#{window_name}").endswith(info["terminal"])
                            if mode == "cancel":
                                run.send_signal(signal.SIGTERM)
                            elif mode == "kill":
                                run.kill()
                            else:
                                (work / "done").touch()
                        out, err = run.communicate(timeout=18)
                        if mode in ("finish", "missing"):
                            assert run.returncode == 0 and not err, (out[:1000], err)
                            assert json.loads(out)["result"]["texts"] == ["done"]
                        elif mode == "cancel":
                            assert "cancelled" in err and "terminal_cleanup" not in err, err
                        else:
                            assert run.returncode == -signal.SIGKILL
                        if not missing:
                            until(waiting)
                            assert observer.poll() is None
                            # Model writes must not turn the observer writable or
                            # leave an extra control client attached between calls.
                            flags = tmux("list-clients", "-F", "#{client_flags}").splitlines()
                            assert len(flags) == 1 and "read-only" in flags[0].split(","), flags
                        print("PASS", mode)
                    finally:
                        (work / "done").touch()
                        if run.poll() is None:
                            run.kill()
    finally:
        if observer:
            observer.stdin.close()
            try:
                observer.wait(timeout=3)
            except sp.TimeoutExpired:
                observer.kill()
                observer.wait()
        if not missing:
            # Only the random private server allocated by this test.
            sp.run(["tmux", "-L", socket, "kill-server"], env=env, capture_output=True, timeout=5)


if __name__ == "__main__":
    if sys.argv[1] == "--turn":
        provider(Path(sys.argv[2]), sys.argv[3])
    else:
        main(Path(sys.argv[1]).resolve(), "--missing" in sys.argv)
