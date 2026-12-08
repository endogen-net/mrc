#!/usr/bin/env python3
"""Late-attach acceptance against two real Hosts and a Broker. No credentials."""
import argparse
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor

def uid():
    return str(uuid.uuid4())

def line(value):
    return (json.dumps(value) + "\n").encode()

def test(bins, root):
    procs = []
    viewer = None
    stream = None
    source, owner, broker = root/"host.sock", root/"wizard.sock", root/"broker/control.sock"
    run, handle = uid(), uid()
    cfg = dict(source_host=str(source), broker=str(broker), supervisor=str(owner), directory=str(root/"observations"))
    env = dict(os.environ, PATH=str(bins)+":"+os.environ["PATH"], TOKIO_WORKER_THREADS="2")
    def service(binary, args, endpoint):
        p = subprocess.Popen([bins/binary, *args], env=env)
        procs.append(p)
        deadline = time.monotonic()+8
        while not endpoint.exists():
            assert p.poll() is None and time.monotonic()<deadline, binary
            time.sleep(.02)
        return p
    versions = {kind:json.loads(subprocess.check_output([bins/name,"describe","--json"]))["version"]
                for kind,name in [("host","mrcd"),("broker","mrc-broker")]}
    def rpc(path, op, trace=None, **args):
        kind = "broker" if path==broker else "host"
        req = dict(protocol="mrc-"+kind, version=versions[kind], request_id=uid(), command=dict(operation=op,**args))
        if kind=="host": req["trace_id"] = trace or uid()
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(8)
            s.connect(str(path))
            s.sendall(line(req))
            reply=json.loads(s.makefile("rb").readline())["reply"]
        assert reply["type"]!="error", (op,reply)
        return reply
    def tool(op, *, observation=None, **args):
        request=dict(protocol="mrc-component", version=1, trace_id=uid(),request_id=uid(),
                     operation=op,input=args if op=="follow_list" else dict(handle=observation or handle,**args),config=cfg)
        p=subprocess.run([bins/"mrc-tool-follow","invoke"],input=line(request),capture_output=True,timeout=10,env=env)
        assert p.returncode==0,(op,p.stdout,p.stderr)
        return json.loads(p.stdout)["result"]
    def publish(trace, text):
        with socket.socket(socket.AF_UNIX) as sock:
            sock.connect(ingress)
            sock.sendall(line(dict(protocol="mrc-output",version=2,trace_id=trace,timestamp_ms=1,
                target_id="progress",component="fixture",instance_id="fixture",kind="diagnostic",
                surface="diagnostic",values={"":text})))
    try:
        service("mrcd",["--socket",source],source)
        supervisor=service("mrcd",["--socket",owner],owner)
        service("mrc-broker",["--directory",broker.parent],broker)
        ingress=rpc(broker,"open",target_id="progress")["socket_path"]
        rpc(broker,"register",target_id="progress",host_socket=str(source),
            select=dict(kinds=["diagnostic"]),scope=dict(type="activity",trace_id=run))
        def payload():
            return dict(protocol="mrc-component",version=1,trace_id=run,operation="fixture",input={},config={})
        flag=root/"exit"
        script="import os,sys,time; sys.stdin.read();\nwhile not os.path.exists(sys.argv[1]): time.sleep(.02)"
        rpc(source,"submit",trace=run,invocation=dict(endpoint=dict(command=sys.executable,args=["-c",script,str(flag)]),payload=payload()))
        # The ordinary viewer acknowledges receipt before the second subscriber starts.
        viewer=socket.socket(socket.AF_UNIX)
        viewer.settimeout(5)
        viewer.connect(str(broker))
        viewer.sendall(line(dict(protocol="mrc-broker", version=versions["broker"],
                                 request_id=uid(), command=dict(operation="attach", target_id="progress"))))
        stream=viewer.makefile("rb")
        assert json.loads(stream.readline())["reply"]["type"]=="attached"
        publish(run,"pre-attachment")
        assert json.loads(stream.readline())["values"][""]=="pre-attachment"
        tool("follow_open",invocation_id=run,target_ids=["progress"])
        deadline=time.monotonic()+8
        while True:
            view=tool("follow_read")
            if view["phase"]=="attached": break
            assert view["phase"]=="starting" and time.monotonic()<deadline,view
            time.sleep(.04)
        assert not view["events"],view
        assert tool("follow_list")["observations"][0]["handle"]==handle
        with ThreadPoolExecutor(max_workers=1) as pool:
            pending=pool.submit(tool,"follow_read",after=0,wait_ms=3000)
            time.sleep(.2)
            publish(uid(),"different invocation")
            publish(run,"test running")
            view=pending.result()
        assert [e["record"]["values"][""] for e in view["events"]]==["test running"],view
        received=set()
        while "test running" not in received:
            received.add(json.loads(stream.readline())["values"][""])
        # A real model tool publishes a single authored diagnostic. Both the
        # terminal-side reader and Wizard's model-facing follow_read see it.
        message = "A reader still uses the old format."
        request = dict(protocol="mrc-component", version=1, trace_id=run, request_id=uid(),
                       operation="inform", input={"message": message}, config={},
                       output_targets=[dict(id="progress", socket_path=ingress,
                                            select=dict(kinds=["diagnostic"]))])
        result = subprocess.run([bins/"mrc-tool-inform", "invoke"], input=line(request),
                                env=env, capture_output=True, timeout=8, check=True)
        assert json.loads(result.stdout)["result"] == {"accepted": True}
        note = json.loads(stream.readline())
        assert (note["component"], note["surface"], note["kind"], note["trace_id"]) == (
            "mrc-tool-inform", "model.note", "diagnostic", run)
        assert note["values"][""] == {"message": message}
        view = tool("follow_read", after=view["next_after"], wait_ms=3000)
        assert [e["record"] for e in view["events"]] == [note], view
        stream.close()
        viewer.close()
        cursor=view["next_after"]
        # The observing tool process has exited. No model or terminal reader is active.
        interrupted=uid()
        tool("follow_open",observation=interrupted,invocation_id=run,target_ids=["progress"])
        deadline=time.monotonic()+8
        while tool("follow_read",observation=interrupted)["phase"]!="attached":
            assert time.monotonic()<deadline
            time.sleep(.04)
        publish(run,"final diagnostic")
        tail=tool("follow_read",observation=interrupted,wait_ms=3000)
        assert tail["events"][-1]["record"]["values"][""]=="final diagnostic",tail
        # Kill just this worker through its Host. Leave its spool untouched
        # until a fresh supervisor is listening at the same endpoint.
        rpc(owner,"cancel",invocation_id=interrupted)
        deadline=time.monotonic()+8
        while rpc(owner,"inspect",invocation_id=interrupted)["activity"]["state"]!="exited":
            assert time.monotonic()<deadline
            time.sleep(.04)
        flag.touch()
        deadline=time.monotonic()+10
        while True:
            view=tool("follow_read",after=cursor)
            if view["phase"]=="ended": break
            assert time.monotonic()<deadline,view
            time.sleep(.1)
        assert view["source"]["state"]=="exited" and view["events"][-1]["record"]["values"][""]=="final diagnostic",view
        assert view["missing_in_page"]==0 and "unconfirmed" in view["coverage"]
        assert tool("follow_read",after=view["next_after"])["events"]==[]
        assert rpc(broker,"inspect",target_id="progress")["endpoint"].get("collection") is None
        tool("follow_release")
        assert not (Path(cfg["directory"])/handle).exists()
        supervisor.terminate()
        supervisor.wait(timeout=8)
        # The socket is inside this test's private temporary directory.
        owner.unlink(missing_ok=True)
        service("mrcd",["--socket",owner],owner)
        observed=tool("follow_list")["observations"]
        assert len(observed)==1 and observed[0]["handle"]==interrupted,observed
        assert observed[0]["phase"]=="ended" and "observer" in observed[0]["reason"],observed
        tail=tool("follow_read",observation=interrupted)
        assert tail["source"] is None and tail["events"][-1]["record"]["values"][""]=="final diagnostic",tail
        tool("follow_release",observation=interrupted)
        assert tool("follow_list")["observations"]==[]
    finally:
        if stream: stream.close()
        if viewer: viewer.close()
        for p in reversed(procs):
            p.terminate()
            try: p.wait(timeout=6)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()

if __name__=="__main__":
    p=argparse.ArgumentParser()
    p.add_argument("--bins",required=True,type=Path)
    args=p.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        test(args.bins.resolve(),Path(tmp))
    print("passed live follow, busy reader, exit tail and release")
