#!/usr/bin/env python3
"""Isolated real-process acceptance: Execute -> tool -> Gate -> client -> Broker.
No installed service, personal configuration, model, or persistent user data used.
"""
import json
import pathlib
import socket
import subprocess
import tempfile
import threading
import time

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
            chunk = s.recv(65536)
            if not chunk:
                break
            data.extend(chunk)
        assert data.endswith(b"\n") and data.count(b"\n") == 1
        return json.loads(data)


def wait_for(check):
    deadline = time.monotonic()+10
    while not check():
        assert time.monotonic() < deadline, "timed out"
        time.sleep(.02)


def main():
    bins = {"broker": ROOT/"components/broker/target/debug/mrc-broker", "host": ROOT/"components/host/target/debug/mrcd",
            "gate": ROOT/"components/runtime-gate/target/debug/mrc-runtime-gate", "execute": ROOT/"components/execute/target/debug/mrc-execute",
            "adapter": ROOT/"components/execute/target/debug/mrc-runtime-invoke", "tool": ROOT/"components/tools/broker/target/debug/mrc-tool-broker",
            "client": ROOT/"components/tools/broker/target/debug/mrc-broker-client",
            "host_tool": ROOT/"components/tools/host/target/debug/mrc-tool-host",
            "host_client": ROOT/"components/tools/host/target/debug/mrc-host-client"}
    for binary in bins.values():
        assert binary.is_file(), binary
    with tempfile.TemporaryDirectory(prefix="mrc-broker-tools-") as directory:
        d = pathlib.Path(directory)
        host_socket, gate_socket, broker_dir = d/"host.sock", d/"gate.sock", d/"broker"
        broker_socket = broker_dir/"control.sock"
        broker_cfg = dict(broker_socket_path=str(broker_socket), timeout_seconds=2)
        tool_cfg = dict(runtime_gate=dict(socket_path=str(gate_socket), adapter_binary=str(bins["adapter"])), broker=broker_cfg)
        for key in ("tool", "client"):
            p = subprocess.run([str(bins[key]), "describe", "--json"], capture_output=True, timeout=5)
            assert p.returncode == 0 and json.loads(p.stdout)["contracts"]
        reply = invoke(bins["tool"], request("describe_tools"))
        assert reply[0] == 0 and not reply[2], reply
        assert {t["name"] for t in reply[1]["result"]["tools"]} == {"endpoint_list", "endpoint_inspect", "endpoint_read", "endpoint_read_collection"}
        assert all(t["runtime_target"] == "broker" for t in reply[1]["result"]["tools"])
        print("ok: side-effect-free discovery without services")

        config = d/"gate.json"
        config.write_text(json.dumps(dict(socket_path=str(gate_socket), targets={"broker":dict(
            command=str(bins["client"]), args=["invoke"], cwd=None), "host":dict(
            command=str(bins["host_client"]), args=["invoke"], cwd=None)}, max_connections=4, max_timeout_seconds=30, exports=[])))
        processes, logs = [], []

        def start(key, args):
            log = open(d/(key+".log"), "ab")
            logs.append(log)
            process = subprocess.Popen([str(bins[key]), *args], stdout=log, stderr=log)
            processes.append(process)
            return process

        def broker(command):
            return exchange(broker_socket, dict(protocol="mrc-broker", version=5, command=command))["reply"]

        def host(command):
            return exchange(host_socket, dict(protocol="mrc-host", version=7, trace_id=TRACE, command=command))["reply"]

        def endpoint(target):
            reply = invoke(bins["tool"], request("endpoint_inspect", dict(target_id=target), tool_cfg))
            assert reply[0] == 0 and not reply[2], reply
            return reply[1]["result"]["endpoint"]

        try:
            start("host", ["--socket", str(host_socket)])
            service = start("broker", ["--directory", str(broker_dir)])
            start("gate", ["serve", "--config", str(config)])
            wait_for(lambda: all(p.exists() for p in (host_socket, broker_socket, gate_socket)))
            assert broker(dict(operation="open", target_id="local"))["type"] == "opened"
            selection = dict(kinds=["data"], components=["mrc-run"], surfaces=["conversation.steering"])
            scopes = [dict(type="all"), dict(type="goal", goal_id="g"), dict(type="activity", trace_id=TRACE)]
            for target, scope in zip(("all", "goal", "activity"), scopes):
                r = broker(dict(operation="register", target_id=target, host_socket=str(host_socket), select=selection, scope=scope))
                assert r["type"] == "registered", r
                e = endpoint(target)
                assert e["ingress_ready"] and e["attach_available"] and not e["deleting"], e
                assert e["advertisement"] == dict(host_socket=str(host_socket), select=selection, scope=scope), e
                assert e["exports"] == [] and "reference" not in e
            assert endpoint("local")["advertisement"] is None
            listed = invoke(bins["tool"], request("endpoint_list", cfg=tool_cfg))
            assert listed[0] == 0 and listed[1]["result"]["target_ids"] == ["activity", "all", "goal", "local"], listed
            print("ok: Gate/Broker list and inspection, shared/goal/activity scope, local readiness")

            before = broker(dict(operation="list"))
            missing = invoke(bins["tool"], request("endpoint_inspect", dict(target_id="missing"), tool_cfg))
            assert missing[0] == 1 and missing[2][-1]["code"] == "not_found", missing
            assert broker(dict(operation="list")) == before
            for op, inp in [("endpoint_open", {}), ("endpoint_list", dict(broker_socket_path="/untrusted.sock"))]:
                invalid = invoke(bins["tool"], request(op, inp, tool_cfg))
                assert invalid[0] == 2 and invalid[2][-1]["code"] == "invalid_request", invalid
            print("ok: missing/unsupported requests do not create endpoints or accept infrastructure arguments")

            cfg = dict(paths=[str(bins["tool"]), str(bins["host_tool"])],
                       runtime=dict(gate_sockets=dict(broker=str(gate_socket), host=str(gate_socket))),
                       tool_config={str(bins["tool"]):dict(broker=broker_cfg),
                                    str(bins["host_tool"]):dict(host=dict(host_socket_path=str(host_socket), timeout_seconds=2))})
            discovered = invoke(bins["execute"], request("describe", cfg=cfg))
            assert discovered[0] == 0, discovered
            cfg["catalog"] = discovered[1]["result"]["discovery"]["catalog"]
            cfg["paths"] = []
            result = invoke(bins["execute"], request("execute", dict(calls=[dict(id="inspect", name="endpoint_inspect", arguments=dict(target_id="goal"))]), cfg))
            assert result[0] == 0 and '"goal_id": "g"' in json.dumps(result[1]), result
            print("ok: Execute discovery, retained catalog and routed inspection")

            def execute_tool(name, arguments):
                reply = invoke(bins["execute"], request("execute", dict(calls=[dict(id="workflow", name=name, arguments=arguments)]), cfg))
                assert reply[0] == 0 and not reply[2], reply
                call = reply[1]["result"]["batch"]["results"][0]
                assert call["status"] == "completed", call
                return call["response"]["result"]

            # Authoritative association: actual admitted payload, not current intent.
            captured = d/"admitted.json"
            submitted = host(dict(operation="submit", goal_id="g", invocation=dict(cwd=None,
                endpoint=dict(command="/bin/sh", args=["-c", 'cat > "$1"; exec sleep 30', "fixture", str(captured)]),
                payload=request("fixture"))))
            assert submitted == dict(type="submitted", invocation_id=TRACE), submitted
            wait_for(lambda: captured.exists() and captured.stat().st_size > 0)
            page = execute_tool("activity_list", dict(goal_id="g"))
            assert [a["invocation_id"] for a in page["activities"]] == [TRACE], page
            inspected = execute_tool("activity_inspect", dict(invocation_id=TRACE))
            admitted = json.loads(captured.read_text())["output_targets"]
            assert inspected["output_targets"] == admitted and len(admitted) == 3, inspected
            assert inspected["activity"]["goal_id"] == "g"
            # Withdraw an admitted endpoint; introduce a new applicable one.
            assert broker(dict(operation="delete", target_id="activity"))["type"] == "deleted"
            assert broker(dict(operation="register", target_id="later", host_socket=str(host_socket), select=selection, scope=scopes[0]))["type"] == "registered"
            assert execute_tool("activity_inspect", dict(invocation_id=TRACE))["output_targets"] == admitted
            assert not endpoint("later")["socket_path"] in {t["socket_path"] for t in admitted}
            gone = invoke(bins["tool"], request("endpoint_inspect", dict(target_id="activity"), tool_cfg))
            assert gone[0] == 1 and gone[2][-1]["code"] == "not_found", gone
            target = next(t for t in admitted if t["id"] == "goal")
            receiver = execute_tool("endpoint_inspect", dict(target_id=target["id"]))["endpoint"]
            assert receiver["socket_path"] == target["socket_path"] and receiver["attach_available"]
            record = dict(protocol="mrc-output", version=2, trace_id=TRACE, timestamp_ms=1,
                target_id=target["id"], component="mrc-run", instance_id="fixture", kind="data",
                surface="conversation.steering", values={"":dict(text="association fixture")})
            stopped = threading.Event()
            def publish_admitted():
                with socket.socket(socket.AF_UNIX) as producer:
                    producer.connect(target["socket_path"])
                    while not stopped.wait(.03):
                        producer.sendall((json.dumps(record)+"\n").encode())
            writer = threading.Thread(target=publish_admitted); writer.start()
            try:
                observed = execute_tool("endpoint_read", dict(target_id=target["id"], limits=dict(duration_seconds=2, max_records=1, max_bytes=8192)))["read"]
            finally:
                stopped.set(); writer.join(timeout=5)
            assert observed["end_reason"] == "record_limit" and observed["records"][0]["trace_id"] == TRACE, observed
            assert execute_tool("activity_cancel", dict(invocation_id=TRACE))["requested"]
            wait_for(lambda: host(dict(operation="inspect", invocation_id=TRACE))["activity"]["state"] == "exited")
            assert execute_tool("activity_inspect", dict(invocation_id=TRACE))["output_targets"] == admitted
            print("ok: Execute/Gate activity -> frozen targets -> endpoint -> live read; withdrawal, no retargeting, cancel/settlement")

            # Real Broker/Gate reads: quiet deadline, complete native records, and byte cap.
            def read_input(**limits):
                return dict(target_id="local", limits=dict(duration_seconds=1, max_records=2,
                    max_bytes=8192) | limits)

            quiet = invoke(bins["execute"], request("execute", dict(calls=[dict(id="read", name="endpoint_read", arguments=read_input())]), cfg))
            assert quiet[0] == 0 and '"end_reason": "deadline"' in json.dumps(quiet[1]), quiet
            print("ok: Execute/Gate/Broker bounded quiet read, no fabricated idle claim")

            native = dict(protocol="mrc-output", version=2, trace_id=TRACE, timestamp_ms=1,
                target_id="local", component="mrc-run", instance_id="test", kind="data",
                surface="conversation.steering", values={"":dict(text="live steering")})
            wire_record = (json.dumps(native)+"\n").encode()
            ingress = endpoint("local")["socket_path"]
            stop_writer = threading.Event()
            def produce():
                with socket.socket(socket.AF_UNIX) as producer:
                    producer.connect(ingress)
                    while not stop_writer.wait(.03):
                        producer.sendall(wire_record)
            for limits, reason in [(dict(max_records=2), "record_limit"), (dict(max_bytes=20), "byte_limit")]:
                writer = threading.Thread(target=produce)
                stop_writer.clear(); writer.start()
                try:
                    live = invoke(bins["tool"], request("endpoint_read", read_input(**limits), tool_cfg))
                finally:
                    stop_writer.set(); writer.join(timeout=5)
                assert live[0] == 0 and not live[2], live
                data = live[1]["result"]["read"]
                assert data["end_reason"] == reason, live
                if reason == "record_limit":
                    assert data["records"] == [native, native] and data["bytes_read"] == 2*len(wire_record), live
                else:
                    assert data["records"] == [] and data["bytes_read"] == 20, live
            # No previous records are replayed once a fresh attachment is made.
            time.sleep(.1)
            quiet = invoke(bins["tool"], request("endpoint_read", read_input(), tool_cfg))
            assert quiet[0] == 0 and quiet[1]["result"]["read"]["records"] == [], quiet
            missing = invoke(bins["tool"], request("endpoint_read", dict(read_input(), target_id="missing"), tool_cfg))
            assert missing[0] == 1 and missing[2][-1]["code"] == "not_found", missing
            print("ok: native records/trace preserved, record and byte limits, no replay or implicit commissioning")

            # Hosted result delivery remains a selected output, nested results stay stdout.
            with socket.socket(socket.AF_UNIX) as receiver:
                out = d/"output.sock"
                receiver.bind(str(out)); receiver.listen(2); receiver.settimeout(5)
                captured = []
                def read_result():
                    with receiver.accept()[0] as connection:
                        connection.settimeout(5)
                        data = bytearray()
                        while True:
                            chunk = connection.recv(65536)
                            if not chunk:
                                break
                            data.extend(chunk)
                        captured.extend(json.loads(line) for line in data.splitlines())
                reader = threading.Thread(target=read_result)
                reader.start()
                req = request("endpoint_inspect", dict(target_id="goal"), tool_cfg)
                req["result_delivery"] = "targets"
                req["output_targets"] = [dict(id="viewer", socket_path=str(out), select=dict(kinds=["result"], components=["mrc-tool-broker"]))]
                result = invoke(bins["tool"], req)
                reader.join(timeout=10)
                assert not reader.is_alive() and result == (0, None, []), result
                assert len(captured) == 1 and '"target_id": "goal"' in json.dumps(captured), captured
            print("ok: normal selected hosted-result delivery")

            service.terminate(); service.wait(timeout=10)
            assert service.returncode == 0
            start("broker", ["--directory", str(broker_dir)])
            wait_for(broker_socket.exists)
            assert endpoint("goal")["advertisement"]["scope"] == scopes[1]
            print("ok: durable intent inspectable after Broker restart, no synthetic presence claims")

            # Each fake service handles one request; direct client validates the service boundary.
            for kind in ("wrong_id", "duplicate", "oversize", "timeout"):
                path = d/(kind+".sock")
                with socket.socket(socket.AF_UNIX) as fake:
                    fake.bind(str(path)); fake.listen(1); fake.settimeout(5)
                    def serve_bad():
                        with fake.accept()[0] as connection:
                            connection.recv(65536)
                            if kind == "timeout":
                                time.sleep(1.3); return
                            if kind == "oversize":
                                data = b"x"*131074
                            elif kind == "duplicate":
                                data = b'{"protocol":"mrc-broker","version":5,"version":5,"reply":{"type":"targets","target_ids":[]}}\n'
                            else:
                                e = dict(target_id="other", socket_path="/receiver.sock", deleting=False,
                                         ingress_ready=True, attach_available=True, advertisement=None, exports=[])
                                data = (json.dumps(dict(protocol="mrc-broker", version=5, reply=dict(type="endpoint", endpoint=e)))+"\n").encode()
                            try:
                                connection.sendall(data)
                            except BrokenPipeError:
                                pass
                    worker = threading.Thread(target=serve_bad)
                    worker.start()
                    r = invoke(bins["client"], request("endpoint_inspect", dict(target_id="goal"),
                        dict(broker_socket_path=str(path), timeout_seconds=1)))
                    worker.join(timeout=5)
                    assert not worker.is_alive() and r[0] == 1, r
                    expected = {"timeout":"dependency_timeout", "oversize":"dependency_response_limit"}.get(kind, "dependency_response_invalid")
                    assert r[2][-1]["code"] == expected, r
            print("ok: bounded timeout/oversize and malformed/mismatched service replies")
            # Controlled attachment streams exercise framing and cleanup at the public boundary.
            for kind in ("coalesced", "fragmented", "disconnected", "partial_eof", "malformed", "malformed_after_good", "wrong_target", "duplicate_record",
                         "deadline_partial", "byte_partial", "handshake_timeout", "cancel_client", "cancel_tool"):
                path = d/("read-"+kind+".sock")
                attached = threading.Event()
                closed = threading.Event()
                with socket.socket(socket.AF_UNIX) as fake:
                    fake.bind(str(path)); fake.listen(1); fake.settimeout(5)
                    def stream():
                        with fake.accept()[0] as c:
                            c.settimeout(5)
                            command = json.loads(c.makefile("rb").readline())
                            assert command["command"] == dict(operation="attach", target_id="local"), command
                            if kind == "handshake_timeout":
                                time.sleep(1.3)
                                closed.set(); return
                            ack = (json.dumps(dict(protocol="mrc-broker", version=5,
                                reply=dict(type="attached", target_id="local")))+"\n").encode()
                            if kind in ("coalesced", "disconnected"):
                                c.sendall(ack+wire_record)
                            else:
                                c.sendall(ack)
                                if kind == "fragmented":
                                    c.sendall(wire_record[:17]); time.sleep(.02); c.sendall(wire_record[17:])
                                elif kind in ("partial_eof", "deadline_partial", "byte_partial"):
                                    c.sendall(b"partial")
                                elif kind == "malformed": c.sendall(b"not-json\n")
                                elif kind == "malformed_after_good": c.sendall(wire_record+b"not-json\n")
                                elif kind == "wrong_target":
                                    c.sendall((json.dumps(native | dict(target_id="other"))+"\n").encode())
                                elif kind == "duplicate_record":
                                    c.sendall(wire_record.replace(b'"version": 2', b'"version": 2, "version": 2'))
                            attached.set()
                            if kind in ("partial_eof", "disconnected"):
                                closed.set(); return
                            assert c.recv(1) == b"", "reader did not close its attachment"
                            closed.set()
                    worker = threading.Thread(target=stream)
                    worker.start()
                    inp = read_input(max_records=2 if kind in ("disconnected", "malformed_after_good") else 1, max_bytes=3 if kind == "byte_partial" else 8192)
                    client_cfg = dict(broker_socket_path=str(path), timeout_seconds=1)
                    binary, config_for_read = bins["client"], client_cfg
                    if kind == "cancel_tool":
                        binary, config_for_read = bins["tool"], dict(tool_cfg, broker=client_cfg)
                    req = request("endpoint_read", inp, config_for_read)
                    if kind.startswith("cancel_"):
                        p = subprocess.Popen([str(binary), "invoke"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                        processes.append(p)
                        p.stdin.write((json.dumps(req)+"\n").encode()); p.stdin.flush()
                        assert attached.wait(5)
                        p.terminate()
                        stdout, stderr = p.communicate(timeout=10)
                        assert p.returncode == 1 and json.loads(stdout)["result"] == dict(result_complete=False) and json.loads(stderr.splitlines()[-1])["code"] == "cancelled", (p.returncode, stdout, stderr)
                    else:
                        r = invoke(binary, req)
                        if kind == "handshake_timeout":
                            assert r[0] == 1 and r[2][-1]["code"] == "dependency_timeout", r
                        else:
                            assert r[0] == 0 and not r[2], r
                            data = r[1]["result"]["read"]
                            expected = {"coalesced":"record_limit", "fragmented":"record_limit", "disconnected":"disconnected", "deadline_partial":"deadline", "byte_partial":"byte_limit"}.get(kind, "malformed_record")
                            assert data["end_reason"] == expected, r
                            assert data["records"] == ([native] if kind in ("coalesced", "fragmented", "disconnected", "malformed_after_good") else []), r
                    worker.join(timeout=7)
                    assert not worker.is_alive() and (closed.is_set() or kind == "partial_eof"), kind
            print("ok: coalesced/fragmented frames, malformed/partial/wrong-target records, handshake deadline, client and Gate cancellation close attachments")
        finally:
            for process in reversed(processes):
                if process.poll() is None:
                    process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill(); process.wait(timeout=5)
            for log in logs:
                log.close()


if __name__ == "__main__":
    main()
