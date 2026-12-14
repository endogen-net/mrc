#!/usr/bin/env python3
"""Isolated real-process acceptance for Execute -> tool -> Gate -> Host client -> mrcd.
No installed services, model credentials, stores, or personal configuration used.
"""
import argparse
import copy
import json
import pathlib
import socket
import subprocess
import tempfile
import threading
import time
import uuid

ROOT = pathlib.Path(__file__).resolve().parents[3]
TRACE = "12345678-1234-4234-8234-123456789abc"


def request(op, inp=None, cfg=None):
    return dict(protocol="mrc-component", version=1, trace_id=TRACE,
                request_id="test", operation=op, input=inp or {}, config=cfg or {})


def invoke(binary, req):
    p = subprocess.run([str(binary), "invoke"], input=(json.dumps(req)+"\n").encode(),
                       capture_output=True, timeout=25)
    return p.returncode, json.loads(p.stdout) if p.stdout else None, [json.loads(l) for l in p.stderr.splitlines()]


def exchange(path, req):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect(str(path))
        s.sendall((json.dumps(req)+"\n").encode())
        data = bytearray()
        while True:
            part = s.recv(65536)
            if not part:
                break
            data.extend(part)
        assert data.endswith(b"\n") and data.count(b"\n") == 1
        return json.loads(data)


def host_call(path, command, trace=None):
    req = dict(protocol="mrc-host", version=7, trace_id=trace or str(uuid.uuid4()), command=command)
    reply = exchange(path, req)
    assert reply["trace_id"] == req["trace_id"]
    return reply["reply"]


def wait_for(check):
    deadline = time.monotonic()+15
    while True:
        if check():
            return
        assert time.monotonic() < deadline, "timed out"
        time.sleep(.02)


def main(args):
    bins = {
        "host": args.host or ROOT/"components/host/target/debug/mrcd",
        "gate": args.gate or ROOT/"components/runtime-gate/target/debug/mrc-runtime-gate",
        "execute": args.execute or ROOT/"components/execute/target/debug/mrc-execute",
        "adapter": args.adapter or ROOT/"components/execute/target/debug/mrc-runtime-invoke",
        "tool": args.tool or ROOT/"components/tools/host/target/debug/mrc-tool-host",
        "client": args.client or ROOT/"components/tools/host/target/debug/mrc-host-client",
    }
    bins = {k: pathlib.Path(v).resolve() for k, v in bins.items()}
    for binary in bins.values():
        assert binary.is_file(), binary
    passed = []

    def ok(name):
        passed.append(name)
        print("PASS", name, flush=True)

    with tempfile.TemporaryDirectory(prefix="mrc-host-tools-") as directory:
        d = pathlib.Path(directory)
        host_socket, gate_socket = d/"host.sock", d/"gate.sock"
        host_cfg = dict(host_socket_path=str(host_socket), timeout_seconds=2)
        tool_cfg = dict(runtime_gate=dict(adapter_binary=str(bins["adapter"]), socket_path=str(gate_socket)), host=host_cfg)
        # Static discovery and tool discovery need no sockets.
        for binary in (bins["client"], bins["tool"]):
            p = subprocess.run([str(binary), "describe", "--json"], capture_output=True, timeout=5)
            assert p.returncode == 0 and json.loads(p.stdout)["contracts"]
        code, product, errors = invoke(bins["tool"], request("describe_tools"))
        assert code == 0 and not errors
        assert {t["name"] for t in product["result"]["tools"]} == {
            "host_session_open", "host_session_close", "host_session_execution", "host_units",
            "host_resolve_interruption", "activity_list", "activity_inspect", "activity_cancel",
            "activity_controls", "activity_steer"}
        assert all(t["runtime_target"] == "host" for t in product["result"]["tools"])
        ok("static discovery without services")

        config = d/"gate.json"
        config.write_text(json.dumps(dict(socket_path=str(gate_socket), targets={"host":dict(command=str(bins["client"]), args=["invoke"], cwd=None)},
                                         max_connections=4, max_timeout_seconds=30, exports=[])))
        processes = []
        logs = []
        try:
            for key, argv in [("host", ["--socket", str(host_socket)]), ("gate", ["serve", "--config", str(config)])]:
                log = open(d/(key+".log"), "wb")
                logs.append(log)
                processes.append(subprocess.Popen([str(bins[key]), *argv], stdout=log, stderr=log))
            wait_for(lambda: host_socket.exists() and gate_socket.exists())
            assert host_call(host_socket, dict(operation="status"))["type"] == "status"

            # Two activities in the same goal must not trigger implicit 'current' selection.
            slow = d/"slow.py"
            slow.write_text("import sys,time\nsys.stdin.readline()\ntime.sleep(60)\n")

            def submit(script, goal, mailbox=False):
                activity = str(uuid.uuid4())
                payload = request("test")
                payload["trace_id"] = activity
                reply = host_call(host_socket, dict(operation="submit", goal_id=goal, mailbox=mailbox, invocation=dict(
                    endpoint=dict(command="/usr/bin/python3", args=[str(script)]), cwd=None, payload=payload)), activity)
                assert reply == dict(type="submitted", invocation_id=activity), reply
                return activity

            ids = [submit(slow, "goal-a"), submit(slow, "goal-a"), submit(slow, "goal-b")]
            first = invoke(bins["tool"], request("activity_list", dict(goal_id="goal-a", limit=1), tool_cfg))
            assert first[0] == 0, first
            page = first[1]["result"]
            assert len(page["activities"]) == 1 and page["next_after"]
            second = invoke(bins["tool"], request("activity_list", dict(goal_id="goal-a", limit=1, after_id=page["next_after"]), tool_cfg))
            assert second[0] == 0 and second[1]["result"]["next_after"] is None, second
            assert {page["activities"][0]["invocation_id"], second[1]["result"]["activities"][0]["invocation_id"]} == set(ids[:2])
            inspect = invoke(bins["tool"], request("activity_inspect", dict(invocation_id=ids[0]), tool_cfg))
            assert inspect[0] == 0 and inspect[1]["result"]["activity"]["goal_id"] == "goal-a", inspect
            ok("real Gate/Host list pagination, goal association and inspection")

            # Regression: the adapter must flush each short reply before process exit.
            for _ in range(20):
                repeated = invoke(bins["tool"], request("activity_list", dict(goal_id="goal-b"), tool_cfg))
                assert repeated[0] == 0 and len(repeated[1]["result"]["activities"]) == 1, repeated
            ok("short helper replies are flushed before successful process exit")

            # Hosted outer delivery still uses normal selection targets; the nested
            # Host client product remains required stdout on the Gate exchange.
            output_socket = d/"output.sock"
            with socket.socket(socket.AF_UNIX) as receiver:
                receiver.bind(str(output_socket))
                receiver.listen(2)
                receiver.settimeout(5)
                captured = []

                def receive_result():
                    with receiver.accept()[0] as connection:
                        connection.settimeout(5)
                        data = bytearray()
                        while True:
                            chunk = connection.recv(65536)
                            if not chunk:
                                break
                            data.extend(chunk)
                        captured.extend(json.loads(line) for line in data.splitlines())
                reader = threading.Thread(target=receive_result)
                reader.start()
                hosted = request("activity_inspect", dict(invocation_id=ids[0]), tool_cfg)
                hosted["result_delivery"] = "targets"
                hosted["output_targets"] = [dict(id="viewer", socket_path=str(output_socket),
                    select=dict(kinds=["result"], components=["mrc-tool-host"]))]
                reply = invoke(bins["tool"], hosted)
                reader.join(timeout=10)
                assert not reader.is_alive() and reply == (0, None, []), reply
                assert len(captured) == 1 and ids[0] in json.dumps(captured), captured
            ok("normal selected output and hosted result delivery, separate from control")

            # Prove the existing Execute routing and retained catalog work unchanged.
            cfg = dict(paths=[str(bins["tool"])], runtime=dict(gate_sockets=dict(host=str(gate_socket))),
                       tool_config={str(bins["tool"]):dict(host=host_cfg)})
            code, product, errors = invoke(bins["execute"], request("describe", cfg=cfg))
            assert code == 0, (code, product, errors)
            catalog = product["result"]["discovery"]["catalog"]
            assert {r["description"]["runtime_target"] for r in catalog["registrations"]} == {"host"}
            cfg["catalog"], cfg["paths"] = catalog, []
            call = dict(id="list", name="activity_list", arguments=dict(goal_id="goal-b"))
            executed = invoke(bins["execute"], request("execute", dict(calls=[call]), cfg))
            assert executed[0] == 0, executed
            assert ids[2] in json.dumps(executed[1])
            ok("Execute discovery, retained catalog and routed tool invocation")

            # Run owns model reasoning. Retain the explicit protocol for old callers.
            assert all(r["description"]["name"] != "set_reasoning_effort" for r in catalog["registrations"])
            controlled = submit(slow, "reasoning-goal", mailbox=True)
            control_request = request("set_reasoning_effort", dict(effort="xhigh"), tool_cfg)
            control_request["request_id"] = "effort-1"
            control_request["trace_id"] = controlled
            changed = invoke(bins["tool"], control_request)
            assert changed[0] == 0, changed
            assert "reasoning_requested" in json.dumps(changed[1]), changed
            pending = host_call(host_socket, dict(operation="controls", invocation_id=controlled))["pending"]
            assert len(pending) == 1 and pending[0]["command"] == dict(type="set_reasoning_effort", effort="xhigh"), pending
            # Same call identity is idempotent, distinct calls can change the setting.
            assert invoke(bins["tool"], control_request)[0] == 0
            assert len(host_call(host_socket, dict(operation="controls", invocation_id=controlled))["pending"]) == 1
            control_request["request_id"] = "effort-2"
            control_request["input"] = dict(effort="medium")
            changed = invoke(bins["tool"], control_request)
            assert changed[0] == 0, changed
            pending = host_call(host_socket, dict(operation="controls", invocation_id=controlled))["pending"]
            assert [m["command"]["effort"] for m in pending] == ["xhigh", "medium"], pending
            host_call(host_socket, dict(operation="ack_controls", invocation_id=controlled,
                submission_ids=[m["submission_id"] for m in pending]))
            host_call(host_socket, dict(operation="close_controls", invocation_id=controlled))
            control_request["request_id"] = "effort-3"
            closed = invoke(bins["tool"], control_request)
            assert closed[0] != 0 and "session_failed" in json.dumps(closed[2]), closed
            host_call(host_socket, dict(operation="cancel", invocation_id=controlled))
            ok("explicit reasoning operation through Gate/Host, ordered controls and closed-mailbox rejection")

            missing = invoke(bins["tool"], request("activity_cancel", {}, tool_cfg))
            assert missing[0] == 2 and missing[2][-1]["code"] == "invalid_request", missing
            bound = copy.deepcopy(tool_cfg)
            bound["host"]["current_activity_id"] = ids[0]
            cancel = invoke(bins["tool"], request("activity_cancel", {}, bound))
            assert cancel[0] == 0 and cancel[1]["result"] == dict(type="cancel_requested", invocation_id=ids[0], requested=True), cancel
            wait_for(lambda: host_call(host_socket, dict(operation="inspect", invocation_id=ids[0]))["activity"]["state"] == "exited")
            settled = invoke(bins["tool"], request("activity_inspect", dict(invocation_id=ids[0]), tool_cfg))
            assert settled[1]["result"]["activity"]["result"]["cancellation_requested"]
            again = invoke(bins["tool"], request("activity_cancel", {}, bound))
            assert again[0] == 0 and again[1]["result"]["requested"] is False, again
            absent = invoke(bins["tool"], request("activity_inspect", dict(invocation_id=str(uuid.uuid4())), tool_cfg))
            assert absent[0] == 1 and absent[2][-1]["code"] == "not_found", absent
            ok("explicit current binding, cancellation request versus settlement, exited/missing activities")

            self_cancel = d/"self-cancel.py"
            self_cancel.write_text("import json,sys,subprocess\nr=json.loads(sys.stdin.readline())\nc="+repr(tool_cfg)+"\nc['host']['current_activity_id']=r['trace_id']\n"
                                   "r.update(operation='activity_cancel',input={},config=c)\nsubprocess.run(["+repr(str(bins["tool"]))+",'invoke'],input=(json.dumps(r)+'\\n').encode(),capture_output=True,timeout=20)\n")
            own = submit(self_cancel, "self")
            wait_for(lambda: host_call(host_socket, dict(operation="inspect", invocation_id=own))["activity"]["state"] == "exited")
            own_info = host_call(host_socket, dict(operation="inspect", invocation_id=own))["activity"]
            assert own_info["result"]["cancellation_requested"], own_info
            ok("cancelling the invoking activity uses Host supervision without detached confirmation")

            # A native test server returns malformed/wrong/absent replies or stalls.
            for case in ["wrong-trace", "wrong-id", "version", "duplicate", "disconnect", "timeout", "limit"]:
                path = d/(case+".sock")
                with socket.socket(socket.AF_UNIX) as listener:
                    listener.bind(str(path))
                    listener.listen(1)
                    listener.settimeout(10)
                    seen = []

                    def server():
                        with listener.accept()[0] as connection:
                            connection.settimeout(5)
                            raw = bytearray()
                            while not raw.endswith(b"\n"):
                                raw.extend(connection.recv(8192))
                            r = json.loads(raw)
                            seen.append(r)
                            reply = dict(protocol="mrc-host", version=7, trace_id=r["trace_id"], reply=dict(type="cancel_requested", invocation_id=ids[1], requested=True))
                            if case == "wrong-trace":
                                reply["trace_id"] = str(uuid.uuid4())
                            if case == "wrong-id":
                                reply["reply"]["invocation_id"] = ids[2]
                            if case == "version":
                                reply["version"] = 5
                            if case == "timeout":
                                time.sleep(1.2)
                                return
                            if case == "disconnect":
                                return
                            data = (json.dumps(reply)+"\n").encode()
                            if case == "duplicate":
                                data = data.replace(b'"requested": true', b'"requested": true, "requested": true')
                            if case == "limit":
                                data = b"x"*(2*1024*1024+2)
                            try:
                                connection.sendall(data)
                            except (BrokenPipeError, ConnectionResetError):
                                assert case == "limit"
                    thread = threading.Thread(target=server)
                    thread.start()
                    native = dict(host_socket_path=str(path), timeout_seconds=1)
                    result = invoke(bins["client"], request("activity_cancel", dict(invocation_id=ids[1]), native))
                    thread.join(timeout=10)
                    assert not thread.is_alive() and len(seen) == 1
                    assert result[0] == 1 and result[2][-1]["settlement"] == "uncertain", (case, result)
                    assert result[1]["result"]["result_complete"] is False
            ok("bounded native replies, correlation/identity/version/duplicate validation, lost cancel uncertainty, no replay")
        finally:
            for p in reversed(processes):
                if p.poll() is None:
                    p.terminate()
                assert p.wait(timeout=20) == 0
            for log in logs:
                log.close()
    print(f"PASS all {len(passed)} acceptance groups")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ["host", "gate", "execute", "adapter", "tool", "client"]:
        parser.add_argument("--"+name, type=pathlib.Path)
    main(parser.parse_args())
