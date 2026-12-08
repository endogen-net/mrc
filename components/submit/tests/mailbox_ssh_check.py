"""Bounded local/SSH mailbox regression using explicit source-built binaries.

Starts a private loopback sshd and Host, real Submit/Run/Turn/Execute/Setup,
synthetic Auth and an HTTP provider. No VM, installation or user stores.
Loopback SSH exercises real forwarding but is not a cross-host deployment test.
"""
import argparse
import copy
import http.server
import json
import os
from pathlib import Path
import pwd
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import uuid


def wait_for(read, predicate, label, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = read()
        if predicate(value):
            return value
        time.sleep(.03)
    raise AssertionError(f"timeout: {label}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", required=True)
    parser.add_argument("--sshd-bin", required=True)
    args = parser.parse_args()
    bins = Path(args.bin_dir).resolve()
    for name in ("mrc-mailbox", "mrcd", "mrc-submit", "mrc-run", "mrc-turn", "mrc-execute", "mrc-setup"):
        assert (bins / name).is_file(), name
    directory = Path(tempfile.mkdtemp(prefix="mrc-mailbox-check-"))
    os.chmod(directory, 0o700)
    print(f"Evidence: {directory}", flush=True)
    env = dict(os.environ, HOME=str(directory), XDG_CONFIG_HOME=str(directory / "config"),
               XDG_DATA_HOME=str(directory / "data"), XDG_STATE_HOME=str(directory / "state"),
               XDG_RUNTIME_DIR=str(directory))
    for key in ("MRC_ERROR_SOCKET", "MRC_INVOCATION_RETENTION", "MRC_OBSERVER_SOCKET"):
        env.pop(key, None)
    mailbox_version = json.loads(subprocess.check_output([str(bins / "mrc-mailbox"), "describe", "--json"], env=env))["version"]
    version = json.loads(subprocess.check_output([str(bins / "mrcd"), "describe", "--json"], env=env))["version"]
    host_socket = directory / "host.sock"
    exchanges = []
    mailbox_refs = {}
    live_ready = set()
    def address(instance):
        if instance not in mailbox_refs:
            described = wait_for(lambda: host("mailbox_describe", invocation_id=instance),
                                 lambda r: r.get("type") == "mailbox_description", "Mailbox allocation")
            mailbox_refs[instance] = described["mailbox_id"]
        return mailbox_refs[instance]
    def host(operation, **fields):
        if operation == "mailbox_submit":
            instance = fields["invocation_id"]
            if instance not in live_ready:
                wait_for(lambda: host("mailbox_describe", invocation_id=instance),
                         lambda r: r.get("type") == "mailbox_description" and (r.get("description") or {}).get("interface") == "run",
                         "attached Run control contract")
                live_ready.add(instance)
            fields["mailbox_id"] = address(instance)
        trace = fields["invocation"]["payload"]["trace_id"] if operation == "submit" else str(uuid.uuid4())
        request = dict(protocol="mrc-host", version=version, request_id=str(uuid.uuid4()),
                       trace_id=trace, command=dict(operation=operation, **fields))
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(60)
            stream.connect(str(host_socket))
            stream.sendall(json.dumps(request).encode() + b"\n")
            response = json.loads(stream.makefile("rb").readline())
        assert response["request_id"] == request["request_id"], response
        assert response["trace_id"] == request["trace_id"], response
        exchanges.append(dict(request=request, response=response))
        return response["reply"]
    def endpoint(name, *extra):
        return dict(command=str(bins / name), args=list(extra) or ["invoke"])

    children, files = [], []
    def spawn(command, name, **kwargs):
        stdout = (directory / f"{name}.stdout").open("wb")
        stderr = (directory / f"{name}.stderr").open("wb")
        files.extend((stdout, stderr))
        process = subprocess.Popen(command, stdout=stdout, stderr=stderr, **kwargs)
        children.append(process)
        return process
    live = {}
    provider_requests = []
    mailbox_endpoints = {}
    def mailbox(command, **fields):
        fields["mailbox_id"] = address(fields["instance_id"])
        request = dict(protocol="mrc-mailbox", version=mailbox_version, request_id=str(uuid.uuid4()),
                       trace_id=fields.get("instance_id",str(uuid.uuid4())),command=dict(type=command,**fields))
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(60)
            stream.connect(mailbox_endpoints["consumer"])
            stream.sendall(json.dumps(request).encode()+b"\n")
            response=json.loads(stream.makefile("rb").readline())
        assert response["request_id"]==request["request_id"] and response["trace_id"]==request["trace_id"]
        exchanges.append(dict(request=request,response=response))
        return response["reply"]
    class Provider(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            provider_requests.append(body)
            if live and live["marker"] in json.dumps(body["input"]) and not live["started"].is_set():
                live["started"].set()
                assert live["release"].wait(15), "live-control fixture release timeout"
            item = dict(type="message", id="answer", role="assistant", status="completed",
                        content=[dict(type="output_text", text="mailbox checked", annotations=[])])
            event = dict(type="response.completed", response=dict(status="completed", output=[item]))
            data = ("data: " + json.dumps(event) + "\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        def log_message(self, *_):
            pass
    provider = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    thread = threading.Thread(target=provider.serve_forever, daemon=True)
    thread.start()
    try:
        for name in ("host-key", "client-key"):
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(directory / name)], check=True)
        (directory / "authorized_keys").write_bytes((directory / "client-key.pub").read_bytes())
        with socket.socket() as stream:
            stream.bind(("127.0.0.1", 0))
            port = stream.getsockname()[1]
        (directory / "sshd.conf").write_text(
            f"Port {port}\nListenAddress 127.0.0.1\nHostKey {directory}/host-key\n"
            f"PidFile {directory}/sshd.pid\nAuthorizedKeysFile {directory}/authorized_keys\n"
            "UsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n"
            # Keys are private to this fixture; /tmp's ancestor mode is not an SSH assertion.
            "StrictModes no\nAllowStreamLocalForwarding yes\nAllowTcpForwarding yes\n")
        sshd = spawn([args.sshd_bin, "-D", "-e", "-f", str(directory / "sshd.conf")], "sshd")
        key = (directory / "host-key.pub").read_text().split()
        (directory / "known_hosts").write_text(f"[127.0.0.1]:{port} {key[0]} {key[1]}\n")
        (directory / "ssh.conf").write_text(
            f"Host mailbox-test\n HostName 127.0.0.1\n Port {port}\n"
            f" User {pwd.getpwuid(os.getuid()).pw_name}\n IdentityFile {directory}/client-key\n"
            f" UserKnownHostsFile {directory}/known_hosts\n IdentitiesOnly yes\n BatchMode yes\n")
        connection = dict(ssh_binary=shutil.which("ssh"), destination="mailbox-test", config_file=str(directory / "ssh.conf"))
        def ssh_ready():
            assert sshd.poll() is None, "private sshd exited"
            return subprocess.run([connection["ssh_binary"], "-F", connection["config_file"],
                                   "-o", "ConnectTimeout=1", "mailbox-test", "true"], capture_output=True).returncode == 0
        wait_for(ssh_ready, bool, "private SSH readiness", seconds=5)
        # Capture the public service launch configuration, not service internals.
        mailbox_wrapper=directory/"mailbox-wrapper.py"
        mailbox_wrapper.write_text(f"""#!{sys.executable}
import json,os,sys
from pathlib import Path
args=sys.argv[1:]
Path({str(directory/'mailbox-start.json')!r}).write_text(json.dumps(dict(owner=args[args.index('--socket')+1],consumer=args[args.index('--consumer-socket')+1],pid=os.getpid())))
os.execv({str(bins/'mrc-mailbox')!r},['mrc-mailbox']+args)
""")
        mailbox_wrapper.chmod(0o700)
        env["MRC_MAILBOX_BIN"]=str(mailbox_wrapper)
        daemon = spawn([str(bins / "mrcd"), "--socket", str(host_socket)], "host", env=env)
        wait_for(lambda: host_socket.exists(), bool, "Host listener")
        mailbox_endpoints.update(json.loads((directory/"mailbox-start.json").read_text()))
        auth = directory / "auth.py"
        auth.write_text("""import json,sys,time
from pathlib import Path
r=json.loads(sys.stdin.readline());root=Path(__file__).parent
deadline=time.monotonic()+15
while not (root/('allow-'+r['trace_id'])).exists():
 if time.monotonic()>deadline: raise RuntimeError('auth gate timeout')
 time.sleep(.02)
print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],
 'request_id':r.get('request_id'),'result':{'account_id':'test',
 'access_token':'synthetic-test-only','expires_at':2100000000}}))
""")
        wrapper = directory / "run.py"
        wrapper.write_text(f"""import json,sys,os
from pathlib import Path
line=sys.stdin.buffer.readline();r=json.loads(line)
root=Path({str(directory)!r});(root/('run-'+r['trace_id']+'.json')).write_bytes(line)
read,write=os.pipe();os.write(write,line);os.close(write);os.dup2(read,0);os.close(read)
os.execv({str(bins/'mrc-run')!r},['mrc-run','invoke'])
""")
        # The captured request is small enough for the fixture's pipe write.
        runtime = dict(auth_endpoint=dict(command=sys.executable, args=[str(auth)]), account="test",
                       run_endpoint=dict(command=sys.executable, args=[str(wrapper)]), launch_cwd=str(directory),
                       execution=dict(response_url=f"http://127.0.0.1:{provider.server_port}/responses", workdir=str(directory),
                                      settings=dict(model="synthetic", instructions="", reasoning_effort="low",
                                                    reasoning_summary="none", reasoning_context="current_turn"),
                                      turn_endpoint=endpoint("mrc-turn"), execute_endpoint=endpoint("mrc-execute"),
                                      max_turns=2, max_tool_calls=1, request_timeout_seconds=10,
                                      tool_timeout_seconds=10, runtime=dict(gate_sockets={})))
        for remote in (False, True):
            trace = str(uuid.uuid4())
            selected = copy.deepcopy(runtime)
            if remote:
                selected["run_endpoint"]["ssh"] = connection
            request = dict(protocol="mrc-component", version=1, trace_id=trace, operation="run",
                           input=dict(selection=dict(type="standalone"), runtime=dict(type="snapshot", definition=selected),
                                      prompt="mailbox transport check"),
                           config=dict(setup_endpoint=endpoint("mrc-setup"), auth_endpoint=selected["auth_endpoint"],
                                       consolidate_endpoint=dict(command="/unused", args=["invoke"])))
            assert host("submit", invocation=dict(endpoint=endpoint("mrc-submit"), payload=request), mailbox=True)["type"] == "submitted"
            steering, effort = str(uuid.uuid4()), str(uuid.uuid4())
            for submission_id, command in ((steering, dict(type="steering", text=f"steering-{trace}")),
                                            (effort, dict(type="set_reasoning_effort", effort="high"))):
                assert host("mailbox_submit", interface="run", version=1, invocation_id=trace, submission_id=submission_id, command=command)["type"] == "accepted"
            (directory / f"allow-{trace}").touch()
            activity = wait_for(lambda: host("inspect", invocation_id=trace),
                                lambda r: r.get("activity", {}).get("state") == "exited", "Run settlement")
            assert activity["activity"]["result"]["exit_code"] == 0, activity
            prepared = json.loads((directory / f"run-{trace}.json").read_text())
            path = Path(prepared["mailbox"]["socket_path"])
            assert path!=host_socket and (path != Path(mailbox_endpoints["consumer"])) == remote, path
            if remote:
                assert not path.exists() and not path.parent.exists(), "remote forwarding namespace not removed"
            controls = host("mailbox_inspect", invocation_id=trace)
            assert controls["closed"] and not controls["pending"], controls
            assert steering in controls["acknowledged"] and effort in controls["acknowledged"], controls
            assert provider_requests[-1]["reasoning"]["effort"] == "high", provider_requests[-1]
            assert f"steering-{trace}" in json.dumps(provider_requests[-1]["input"]), provider_requests[-1]
            print(f"PASS: {'SSH' if remote else 'local'} real Run consumes controls; provider sees them; route cleaned", flush=True)

        # Controls submitted during an in-flight SSH provider request affect
        # the next invocation, never the already-sent request.
        trace=str(uuid.uuid4());live.update(marker=f"live-{trace}",started=threading.Event(),release=threading.Event())
        selected=copy.deepcopy(runtime);selected["run_endpoint"]["ssh"]=connection
        request["trace_id"]=trace;request["input"]["runtime"]["definition"]=selected
        request["input"]["prompt"]=live["marker"]
        before=len(provider_requests);(directory/f"allow-{trace}").touch()
        assert host("submit",invocation=dict(endpoint=endpoint("mrc-submit"),payload=request),mailbox=True)["type"]=="submitted"
        assert live["started"].wait(15), "provider request did not reach in-flight gate"
        steering,effort=str(uuid.uuid4()),str(uuid.uuid4())
        assert host("mailbox_submit",interface="run",version=1,invocation_id=trace,submission_id=steering,command=dict(type="steering",text=f"during-{trace}"))["type"]=="accepted"
        assert host("mailbox_submit",interface="run",version=1,invocation_id=trace,submission_id=effort,command=dict(type="set_reasoning_effort",effort="high"))["type"]=="accepted"
        assert provider_requests[before]["reasoning"]["effort"]=="low"
        live["release"].set()
        settled=wait_for(lambda:host("inspect",invocation_id=trace),lambda r:r.get("activity",{}).get("state")=="exited","live SSH controls settlement")
        assert settled["activity"]["result"]["exit_code"]==0,settled
        assert len(provider_requests)==before+2,provider_requests[before:]
        assert provider_requests[before+1]["reasoning"]["effort"]=="high"
        assert f"during-{trace}" in json.dumps(provider_requests[before+1]["input"])
        controls=host("mailbox_inspect",invocation_id=trace)
        assert steering in controls["acknowledged"] and effort in controls["acknowledged"],controls
        live.clear();request["input"]["prompt"]="mailbox transport check"
        print("PASS: steering and effort submitted during in-flight SSH invocation reach only next invocation",flush=True)

        # Route lifetime follows a supervised activity, not an observing caller.
        trace = str(uuid.uuid4())
        payload = dict(protocol="mrc-component", version=1, trace_id=trace, operation="test", input={}, config={})
        assert host("submit", invocation=dict(endpoint=dict(command="/bin/sleep", args=["30"]), payload=payload), mailbox=True)["type"] == "submitted"
        first = mailbox("route", instance_id=trace, connection=connection)
        second = mailbox("route", instance_id=trace, connection=connection)
        assert first == second and first["type"] == "routed", (first, second)
        route = Path(first["socket_path"])
        assert route.is_socket(), route
        cancelled = host("cancel", invocation_id=trace)
        assert cancelled["type"] == "cancel_requested" and cancelled["requested"], cancelled
        wait_for(lambda: host("inspect", invocation_id=trace),
                 lambda r: r.get("activity", {}).get("state") == "exited", "cancelled activity settlement")
        assert not route.exists() and not route.parent.exists(), "cancel did not clean route"
        assert mailbox("route", instance_id=trace, connection=connection)["type"] == "error"
        print("PASS: repeated provisioning reuses route; cancellation retires it; no reopening", flush=True)

        # Provisioning failure must stop before the remote Run is launched.
        trace = str(uuid.uuid4())
        selected = copy.deepcopy(runtime)
        selected["run_endpoint"]["ssh"] = dict(connection, ssh_binary="/bin/false")
        request["trace_id"] = trace
        request["input"]["runtime"]["definition"] = selected
        (directory / f"allow-{trace}").touch()
        assert host("submit", invocation=dict(endpoint=endpoint("mrc-submit"), payload=request), mailbox=True)["type"] == "submitted"
        failed = wait_for(lambda: host("inspect", invocation_id=trace),
                          lambda r: r.get("activity", {}).get("state") == "exited", "provisioning failure")
        assert failed["activity"]["result"]["exit_code"] != 0, failed
        assert not (directory / f"run-{trace}.json").exists(), "Run launched after provisioning failed"
        print("PASS: provisioning failure is explicit and prevents Run launch", flush=True)

        # Disconnect during allocation cannot orphan a route or block cancellation.
        slow_ssh = directory / "slow-ssh.py"
        slow_log = directory / "slow-ssh.jsonl"
        slow_ssh.write_text(f"""#!{sys.executable}
import json,os,sys,time
with open({str(slow_log)!r},'a') as f:f.write(json.dumps(sys.argv[1:])+'\\n')
time.sleep(.1)
os.execv({connection['ssh_binary']!r},[{connection['ssh_binary']!r}]+sys.argv[1:])
""")
        slow_ssh.chmod(0o700)
        trace = str(uuid.uuid4())
        payload["trace_id"] = trace
        assert host("submit", invocation=dict(endpoint=dict(command="/bin/sleep", args=["30"]), payload=payload), mailbox=True)["type"] == "submitted"
        allocation = dict(protocol="mrc-mailbox", version=mailbox_version, trace_id=trace, request_id=str(uuid.uuid4()),
                          command=dict(type="route", instance_id=trace,
                                       connection=dict(connection, ssh_binary=str(slow_ssh))))
        with socket.socket(socket.AF_UNIX) as observer:
            observer.connect(mailbox_endpoints["consumer"])
            observer.sendall(json.dumps(allocation).encode() + b"\n")
        wait_for(lambda: slow_log.exists(), bool, "allocation started after observer disconnect")
        cancelled = host("cancel", invocation_id=trace)
        assert cancelled["type"] == "cancel_requested" and cancelled["requested"], cancelled
        wait_for(lambda: host("inspect", invocation_id=trace),
                 lambda r: r.get("activity", {}).get("state") == "exited", "disconnected allocation retirement")
        forwarded = [Path(args[args.index("-R")+1].split(":", 1)[0])
                     for args in map(json.loads, slow_log.read_text().splitlines()) if "-R" in args]
        assert forwarded and all(not p.exists() and not p.parent.exists() for p in forwarded), forwarded
        print("PASS: observer disconnect during provisioning does not abandon cleanup or block cancellation", flush=True)

        trace = str(uuid.uuid4())
        payload["trace_id"] = trace
        assert host("submit", invocation=dict(endpoint=dict(command="/bin/sleep", args=["30"]), payload=payload), mailbox=True)["type"] == "submitted"
        exposed = mailbox("route", instance_id=trace, connection=connection)
        assert exposed["type"] == "routed", exposed
        shutdown_route = Path(exposed["socket_path"])
        daemon.terminate()
        assert daemon.wait(timeout=20) == 0
        assert not shutdown_route.exists() and not shutdown_route.parent.exists(), shutdown_route
        print("PASS: orderly Host shutdown retires the owned export", flush=True)
        assert len(provider_requests) == 4
        assert not Path(mailbox_endpoints["owner"]).exists() and not Path(mailbox_endpoints["consumer"]).exists()
        try:os.kill(mailbox_endpoints["pid"],0)
        except ProcessLookupError:pass
        else:raise AssertionError("mailbox service survived orderly Host shutdown")
        (directory / "verdict.json").write_text(json.dumps(dict(passed=True, provider_requests=provider_requests), indent=2))
    finally:
        (directory / "host-exchanges.json").write_text(json.dumps(exchanges, indent=2))
        for process in reversed(children):
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)
        provider.shutdown()
        provider.server_close()
        thread.join(timeout=5)
        for file in files:
            file.close()


if __name__ == "__main__":
    main()
