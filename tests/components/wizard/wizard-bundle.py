#!/usr/bin/env python3
"""Isolated bundle integration. --release-bin uses real MRC owners except fixture Auth and verification Turn."""
import argparse
import json
import os
from pathlib import Path
import shutil
import shlex
import signal
import subprocess
import sys
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[3]

def package(binary_dir, destination, names):
    subprocess.run([PACKER, binary_dir, destination, *names], check=True)

def invoke(binary, operation, inputs, config):
    trace = str(uuid.uuid4())
    request = dict(protocol="mrc-component", version=1, trace_id=trace, request_id=trace,
                   operation=operation, input=inputs, config=config)
    result = subprocess.run([binary, "invoke"], input=json.dumps(request)+"\n",
                            capture_output=True, text=True, check=True)
    reply = json.loads(result.stdout)
    assert reply["trace_id"] == trace and reply["request_id"] == trace
    return reply["result"]


FIXTURE = r'''#!/usr/bin/env python3
import json,os,signal,socket,sys,uuid
from pathlib import Path
name=Path(sys.argv[0]).name
root=Path(os.environ["FIXTURE_ROOT"])
args=sys.argv[1:]
if (root/"check-private-environment").exists():
    assert "MRC_SOURCE_HANDOFF" not in os.environ, name
if name in ("mrcd","mrc-broker","mrc-runtime-gate"):
    if name=="mrcd": path=Path(args[args.index("--socket")+1])
    elif name=="mrc-broker": path=Path(args[args.index("--directory")+1])/"control.sock"
    else: path=Path(json.loads(Path(args[-1]).read_text())["socket_path"])
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
        s.bind(str(path));s.listen(10)
        while True:
            c,_=s.accept()
            with c:
                r=json.loads(c.makefile("rb").readline())
                if name=="mrc-runtime-gate": r["result"]={"type":"pong"}
                else: r["reply"]={"type":"status" if name=="mrcd" else "targets"}
                c.sendall(json.dumps(r).encode()+b"\n")
elif name=="mrc-auth" and args[0]=="login":
    directory=Path(os.environ["XDG_CONFIG_HOME"])/"mrc-wizard/auth-base/mrc/auth"
    assert args==["login","--directory",str(directory),"--method","dynamic","--enable-plan"]
    directory.mkdir(parents=True,exist_ok=True)
    (directory/"fixture-account").write_text("fixture")
elif name=="mrc-cli":
    import fcntl
    with (root/"d/mrc-wizard/runtime.lock").open("a") as lease:
        try:
            fcntl.flock(lease,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError:
            pass
        else:
            raise AssertionError("CLI did not inherit the runtime lease")
    cfg=Path(args[args.index("--config-path")+1])
    assert cfg==root/"c/mrc-wizard/config.yaml" and cfg.is_file()
    assert args[args.index("--theme")+1]=="cherry-blossom"
    display=Path(args[args.index("--shared-presentation-directory")+1]) if "--shared-presentation-directory" in args else None
    print(args[args.index("--session-banner")+1])
    print("fixture presentation",display)
    print("fixture raw diagnostics","--diagnostics" in args)
    assert os.environ["XDG_CONFIG_HOME"]==str(root/"c")
    assert Path(os.environ["MRC_COMPONENT_BIN_DIRECTORY"]).joinpath("mrc-auth").exists()
    goal=json.loads((root/"s/mrc-wizard/goals.sqlite").read_text())[args[-1]]
    assert int(args[args.index("--expected-goal-revision")+1])==goal["revision"]
    print("fixture attach",args[-1],args[args.index("--prompt-label")+1])
    if (root/"hold-client").exists():
        import time
        (root/"client-ready").touch()
        time.sleep(60)
else:
    r=json.load(sys.stdin);op=r["operation"];i=r["input"];cfg=r["config"]
    result={}
    if op=="status":
        known=(not (root/"fresh-login").exists() or (Path(cfg["directory"])/"fixture-account").exists())
        result={"accounts":[{"account_id":"fixture","state":"authenticated"}] if known else []}
    elif op=="default_get":
        saved=root/"fixture-default"
        result={"default_account":saved.read_text() if saved.exists() else None}
    elif op=="default_set":
        assert i=={"default_account":"fixture"}
        (root/"fixture-default").write_text(i["default_account"])
        result=i
    elif op=="credentials":
        assert i=={"account_id":"fixture"} and cfg["directory"]==str(Path(os.environ["XDG_CONFIG_HOME"])/"mrc-wizard/auth-base/mrc/auth")
        if (root/"expired").exists():
            print(json.dumps({"record":"report","code":"authentication_required"}),file=sys.stderr);sys.exit(1)
        result={"account_id":"fixture","access_token":"secret-fixture-token","expires_at":4102444800}
    elif op=="turn":
        assert not i["tools"] and len(i["context"])==1
        assert cfg["credentials"]["access_token"]=="secret-fixture-token"
        if (root/"reject").exists():
            print(json.dumps({"record":"report","code":"denied","message":"secret-fixture-token"}),file=sys.stderr);sys.exit(2)
        result={"result_complete":True,"turn":{"text":"OK","calls":[],"continuation":{"fixture":True}}}
    elif op=="scope_create": result={"scope_id":str(uuid.uuid4())}
    elif op=="history_index": result={"count":7}
    elif op=="describe_tools":
        result={"tools":[{"version":1,"name":"state_history_index","description":"Inspect history",
        "parameters":{"type":"object","properties":{"scope_id":{"type":"string"}},"required":["scope_id"]},"runtime_target":"state"}]}
        if name=="mrc-tool-state":
            result["tools"].append({"version":1,"name":"state_interaction_get","description":"Read retained interaction",
                "parameters":{"type":"object","properties":{"scope_id":{"type":"string"},"interaction_id":{"type":"string"}},
                              "required":["interaction_id"]},"runtime_target":"state"})
        else: result["tools"][0]["name"]="profile_get"
    elif op=="state_history_index": result={"scope":i["scope_id"],"db":cfg["state"]["database_path"]}
    elif op=="profile_get":
        p=Path(i["directory"])/(i["name"]+".json")
        result={"runtime":json.loads(p.read_text())}
    elif op.startswith("goal_"):
        p=Path(cfg["database_path"])
        goals=json.loads(p.read_text()) if p.exists() else {}
        if op=="goal_get":
            g=next((g for g in goals.values() if g["name"]==i["goal"].get("name") or g["id"]==i["goal"].get("id")),None)
            if not g:
                print(json.dumps(dict(record="report", trace_id=r["trace_id"],component="mrc-goal",code="not_found")),file=sys.stderr);sys.exit(1)
        else:
            goal_id=i.get("goal",{}).get("id",str(uuid.uuid4()))
            revision=0
            if op=="goal_update":
                assert goals[goal_id]["revision"]==i["expected_revision"]
                revision=i["expected_revision"]+1
            d=i["definition"];g={"id":goal_id,"revision":revision,**d}
            goals[g["id"]]=g;p.write_text(json.dumps(goals))
        result={"goal":g}
    print(json.dumps(dict(protocol="mrc-component",version=1,trace_id=r["trace_id"],request_id=r["request_id"],result=result)))
'''


def install_submit_probe(path, real_submit, root):
    # Capture the terminal report for the stale submission only. All normal
    # fixture traffic execs the selected native Submit with its original pipes.
    # Host may append --retention-handoff=local after the invoke operation.
    script = f'''#!/usr/bin/env python3
import os, subprocess, sys
from pathlib import Path
root = Path({str(root)!r})
argv = [{str(real_submit.resolve())!r}, *sys.argv[1:]]
if sys.argv[1:2] != ["invoke"] or not (root/"capture-stale-submit").exists():
    os.execv(argv[0], argv)
result = subprocess.run(argv, stderr=subprocess.PIPE)
sys.stderr.buffer.write(result.stderr)
temp = root/"stale-report.tmp"
temp.write_bytes(result.stderr)
temp.replace(root/"stale-report")
sys.exit(result.returncode)
'''
    path.write_text(script)
    path.chmod(0o755)


def check_two_global_clients(bundle, env, root, first_entry, second_entry, private_goal):
    def wait_until(condition, process, transcript):
        deadline = time.monotonic() + 30
        while not condition():
            assert process.poll() is None and time.monotonic() < deadline, transcript.read_text()
            time.sleep(0.05)

    transcript = root/"first-global-transcript"
    marker = root/"capture-stale-submit"
    with transcript.open("w") as log:
        first = subprocess.Popen([bundle,"--ordinary-config-path",first_entry],env=env,
                                 stdin=subprocess.PIPE,stdout=log,stderr=subprocess.STDOUT,text=True)
        try:
            wait_until(lambda: "to select the investigation target." in transcript.read_text(), first, transcript)
            before = private_goal("/wizard/global")
            second = subprocess.run([bundle,"--ordinary-config-path",second_entry],env=env,
                                    input="/detach\n",text=True,capture_output=True,timeout=60)
            assert second.returncode == 0, second
            after = private_goal("/wizard/global")
            assert before["id"] == after["id"] and before["scope_id"] == after["scope_id"]
            assert before["revision"] < after["revision"]
            marker.touch()
            first.stdin.write("Check the original target\n")
            first.stdin.flush()
            report = root/"stale-report"
            wait_until(report.exists, first, transcript)
            records = [json.loads(line) for line in report.read_bytes().splitlines() if line.startswith(b"{")]
            terminal = next(r for r in records if r.get("component") == "mrc-submit" and r.get("disposition") == "terminal")
            assert terminal["code"] == "conflict", terminal
            assert terminal["facts"]["expected_revision"] == before["revision"]
            assert terminal["facts"]["observed_revision"] == after["revision"]
        finally:
            marker.unlink(missing_ok=True)
            if first.poll() is None:
                try:
                    first.communicate("/detach\n", timeout=10)
                except subprocess.TimeoutExpired:
                    first.kill()
                    first.communicate()


def check_runtime_upgrade():
    import fcntl
    import hashlib
    import zipfile

    with tempfile.TemporaryDirectory(prefix="wizard-upgrade-") as name:
        root = Path(name)
        build = root / "build"
        build.mkdir()
        env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root/"config"),
                   XDG_DATA_HOME=str(root/"data"), XDG_STATE_HOME=str(root/"state"),
                   XDG_RUNTIME_DIR=str(root/"run"))
        data = root/"data/mrc-wizard"
        runtime = data/"runtime"
        env["FIXTURE_ROOT"]=str(root)
        def bundle(label, names):
            names = names + ["mrc-auth", "mrc-turn", "mrc-setup"]
            for exe in names:
                path = build/exe
                path.write_text("#!/bin/sh\n# " + label + "\nread -r line\n")
                if exe in ("mrc-auth", "mrc-turn", "mrc-setup"):
                    path.write_text(FIXTURE)
                path.chmod(0o700)
            target = root/label
            package(build, target, names)
            return target
        def run(target, *args, ok=True, reply=""):
            proc = subprocess.run([target, "--install", *args],
                                  env=env, input=reply+"\n\n", text=True, capture_output=True, timeout=30)
            assert (proc.returncode == 0) == ok, (proc.stdout, proc.stderr)
            return proc

        first = bundle("first", ["mrc-cli", "mrc-obsolete"])
        second = bundle("second", ["mrc-cli", "mrc-added"])

        # Manufacture an actual old-style extraction with no installed manifest.
        with zipfile.ZipFile(first) as archive:
            assert first.open("rb").read(4) == b"\x7fELF"
            assert all(archive.read(helper)[:4] == b"\x7fELF" for helper in ("bound-tool", "wizard-auth"))
            assert not any(name.endswith(".py") for name in archive.namelist())
            manifest = archive.read("manifest.json")
            old = data/"releases"/hashlib.sha256(manifest).hexdigest()[:24]
            for member in json.loads(manifest):
                archive.extract(member, old)
        modified = data/"releases"/("a"*24)
        modified.mkdir()
        (modified/"notes").write_text("keep")
        history = root/"state/mrc-wizard/history.sqlite"
        prefs = root/"config/mrc-wizard/runtime.json"
        for f in (history, prefs):
            f.parent.mkdir(parents=True)
            f.write_bytes(b"existing private data")
        # A saved override is user data, independent of bundled source defaults.
        saved_override = b'{"execution":{"settings":{"model":"preserved-model"}}}\n'
        prefs.write_bytes(saved_override)

        with subprocess.Popen(["/bin/sh", old/"bin/mrc-cli"], stdin=subprocess.PIPE) as live:
            try:
                assert "older private Wizard process" in run(first, "--yes", ok=False).stderr
            finally:
                live.terminate()
        run(first, reply="n\n")
        assert old.is_dir() and not old.is_symlink() and not runtime.exists()
        run(first, "--yes")
        assert old.is_symlink() and old.resolve() == runtime
        cli = runtime/"bin/mrc-cli"
        original = cli.stat().st_ino
        declined=run(first, reply="n")
        assert "Update current installation? [Y/n]" in declined.stdout
        assert cli.stat().st_ino == original
        updated=run(first)
        assert "Installed" in updated.stdout and cli.stat().st_ino != original
        original=cli.stat().st_ino

        with (data/"runtime.lock").open("a") as lease:
            fcntl.flock(lease, fcntl.LOCK_SH)
            assert f"\n    {second} --stop" in run(second, "--yes", ok=False).stderr
            assert f"\n    {first} --stop" in run(first,ok=False).stderr
        assert cli.stat().st_ino == original

        # Corrupt a member while keeping the second bundle's declared manifest.
        broken = root/"broken"
        broken.write_bytes(PACKER.with_name("mrc-wizard-launcher").read_bytes())
        with zipfile.ZipFile(second) as src, zipfile.ZipFile(broken, "a") as dst:
            for member in src.namelist():
                dst.writestr(member, b"bad" if member == "bin/mrc-cli" else src.read(member))
        broken.chmod(0o700)
        assert "Damaged bundle member" in run(broken, "--yes", ok=False).stderr
        assert cli.stat().st_ino == original
        run(second, "--yes")
        assert not (runtime/"bin/mrc-obsolete").exists()
        assert (runtime/"bin/mrc-added").is_file() and cli.read_bytes() == (build/"mrc-cli").read_bytes()
        assert (old/"bin/mrc-cli").samefile(cli) and (modified/"notes").read_text() == "keep"
        assert history.read_bytes() == b"existing private data" and prefs.read_bytes() == saved_override

        # Interrupted after moving the previous tree aside, before publishing its successor.
        runtime.rename(data/".runtime.previous")
        run(second)
        assert cli.exists() and not (data/".runtime.previous").exists()
        cli.write_bytes(b"damaged installed file")
        run(second, "--yes", "--reinstall")
        assert cli.read_bytes() == (build/"mrc-cli").read_bytes()
        print("PASS fixed-path upgrade, legacy migration, busy refusal, failed upgrade and retry")


def main(release, without_sockets, socket_layout):
    check_runtime_upgrade()
    names = subprocess.check_output(["make","-s","--no-print-directory","-f","Makefile","-f","-","list-fixture"],
              input="list-fixture:\n\t@echo $(notdir $(BINARIES))\n", text=True,cwd=ROOT).split()
    prefix = "mw-long-home-layout-" if socket_layout == "long" else "mw-"
    with tempfile.TemporaryDirectory(prefix=prefix) as directory, tempfile.TemporaryDirectory(prefix="r") as runtime_dir:
        root = Path(directory)
        build = root / "build"
        build.mkdir()
        for name in names:
            path = build / name
            if release and name == "mrc-submit":
                install_submit_probe(path, release/name, root)
            elif release and name not in ("mrc-auth", "mrc-turn"):
                path.symlink_to(release / name)
            else:
                path.write_text(FIXTURE)
                path.chmod(0o755)
        bundle = root / "mrc-wizard"
        package(build, bundle, names)
        if release is None and socket_layout == "xdg":
            subprocess.run([sys.executable, ROOT/"tests/installation/system-install.py", "--bundle", bundle], check=True)
        shutil.rmtree(build)
        env = dict(os.environ, HOME=str(root), FIXTURE_ROOT=str(root),
                   XDG_CONFIG_HOME=str(root/"c"),XDG_STATE_HOME=str(root/"s"),
                   XDG_DATA_HOME=str(root/"d"),XDG_RUNTIME_DIR=runtime_dir)
        if socket_layout == "ssh":
            env.pop("XDG_RUNTIME_DIR", None)
        elif socket_layout == "long":
            long_runtime = root/("runtime-" + "x"*80)
            long_runtime.mkdir(mode=0o700)
            env["XDG_RUNTIME_DIR"] = str(long_runtime)
        env.pop("MRC_CLI_CONFIG_DIRECTORY", None)
        os.environ["FIXTURE_ROOT"]=str(root)
        def run(*args, lines=""):
            result = subprocess.run([bundle,*args], input=lines,text=True,env=env,
                                    capture_output=True,timeout=60)
            assert result.returncode == 0,(result.stdout,result.stderr)
            return result.stdout
        def fail(*args, lines=""):
            proc=subprocess.run([bundle,*args],input=lines,text=True,env=env,capture_output=True,timeout=60)
            assert proc.returncode != 0
            return proc.stdout+proc.stderr
        def private_processes():
            # Exact release path in executable or script argv. Never select other instances.
            private = str(root/"d/mrc-wizard/runtime")+"/"
            found = []
            for proc in Path("/proc").glob("[0-9]*"):
                try:
                    words = proc.joinpath("cmdline").read_bytes().decode().split("\0")
                except (OSError, UnicodeError):
                    continue
                if any(w.startswith(private) and "/bin/" in w for w in words[:2]):
                    found.append(int(proc.name))
            return found
        try:
            assert not (root/".local/bin").exists()
            assert "--install" in fail() and not (root/"d").exists()
            (root/"fresh-login").touch()
            setup=run("--install", lines="\n")
            assert "Sign in with ChatGPT" in setup and "Login method" not in setup
            assert all(word in setup for word in ("bin/mrc-cli","Request → mrc-turn","Reply ← mrc-turn","<redacted>","Verified","Complete"))
            assert "secret-fixture-token" not in setup and "fixture attach" not in setup
            cfg=root/"c/mrc-wizard"
            assert not (cfg/"runtime.json").exists() and not (root/"s/mrc-wizard/history.sqlite").exists()
            for marker, expected in (("reject","Error ← mrc-turn"),("expired","No model request was sent")):
                (root/marker).touch()
                failed=fail("--install",lines="\n\n")
                assert expected in failed and "Complete" not in failed and "secret-fixture-token" not in failed,failed
                (root/marker).unlink()
            run("--yes","--install-ordinary")
            assert all((root/".local/bin"/name).is_file() for name in names+["mrc-wizard"])
            ordinary_config=root/"c/mrc"
            ordinary_config.mkdir(parents=True,exist_ok=True)
            registry = ordinary_config/"runtimes.yaml"
            original = registry.read_bytes()
            cfg_custom = root/"installer's custom entry.yaml"
            install_bin = root/"ordinary-test-bin"
            install_bin.mkdir()
            marker_bin = install_bin/"mrc-cli"
            marker_bin.write_bytes(b"pre-existing executable")
            inode = marker_bin.stat().st_ino
            registry.write_text(json.dumps({"default":"ordinary","runtimes":{"ordinary":{
                "launcher":str(marker_bin),"entry":str(cfg_custom)}}}))
            rejected = root/"conflicting.yaml"
            assert "different binding" in fail("--install-ordinary","--ordinary-config-path",str(rejected),"--bindir",str(install_bin))
            assert marker_bin.read_bytes()==b"pre-existing executable" and marker_bin.stat().st_ino==inode
            assert not rejected.exists() and list(install_bin.iterdir())==[marker_bin]
            run("--install-ordinary","--bindir",str(install_bin))
            assert cfg_custom.is_file() and marker_bin.read_bytes()!=b"pre-existing executable"
            registry.write_bytes(original)
            ordinary_db=root/"ordinary.sqlite"
            profiles=root/"ordinary-profiles"
            profiles.mkdir()
            target_id="5d3e1210-7787-44b4-a6a6-64caf920e439"
            context=root/"investigation.json"
            ctx=dict(goal=dict(id=target_id,name="/Gråbo",scope_id="ordinary-scope",runtime="ordinary",account=None),
                     interfaces={},runtime_directory=str(profiles))
            context.write_text(json.dumps(ctx))
            # No actual target services, and a deliberately unusable ordinary CLI config.
            (ordinary_config/"config.yaml").write_text("malformed: [")
            if not release:
                (profiles/"ordinary.json").write_text(json.dumps(dict(recording=dict(
                    state_endpoint={"command":"/test/state","args":["invoke"]},database_path=str(ordinary_db)))))
            private_bin=root/"d/mrc-wizard/runtime/bin"
            if without_sockets:
                saved=root/"s/mrc-wizard/goals.sqlite"
                saved.parent.mkdir(parents=True,exist_ok=True)
                saved.write_bytes(b"retained Wizard state")
            else:
                args=["--persistent","--goal-id",target_id,"--investigation-context",str(context)]
                legacy_broker = None
                if socket_layout == "long":
                    # Retain old definitions even when their directory spelling
                    # cannot itself be used as a Unix socket address.
                    legacy_broker=Path(env["XDG_RUNTIME_DIR"])/"mrc-wizard/broker"
                    legacy_broker.mkdir(parents=True, mode=0o700)
                    (legacy_broker/"targets.json").write_text(json.dumps({
                        "version":3, "endpoints":{"retained":{"advertisement":None,"deleting":False}}
                    }))
                # A new launcher can attach while the user's installed payload stays in place.
                marker = root/"d/mrc-wizard/runtime/manifest.json"
                previous = marker.read_bytes()
                marker.write_bytes(b"{}")
                try:
                    # Pass real switch metadata on a cold start. Every private child,
                    # including the persistent services, must get a clean environment.
                    handoff = root/"source-handoff.json"
                    handoff.write_text(json.dumps(dict(ctx, version=1, entry_path=str(ordinary_config/"config.yaml"))))
                    env["MRC_SOURCE_HANDOFF"] = str(handoff)
                    (root/"check-private-environment").touch()
                    try:
                        first=run(lines="/detach\n")
                    finally:
                        env.pop("MRC_SOURCE_HANDOFF")
                        handoff.unlink()
                    assert marker.read_bytes() == b"{}"
                finally:
                    marker.write_bytes(previous)
                assert "wizard local: /Gråbo" in first,first
                socket_paths=json.loads((root/"s/mrc-wizard/socket-paths.json").read_text())
                socket_dir=Path(socket_paths["directory"])
                assert socket_dir.stat().st_mode & 0o077 == 0
                if socket_layout in ("ssh", "long"):
                    assert socket_dir.parent == Path("/tmp")
                else:
                    assert socket_dir.parent == Path(runtime_dir)
                assert (socket_dir/"s").resolve() == root/"s/mrc-wizard"
                if legacy_broker:
                    assert Path(socket_paths["broker_data"]) == legacy_broker
                    assert json.loads((legacy_broker/"targets.json").read_text())["endpoints"]["retained"] == {"advertisement":None,"deleting":False}
                assert len(os.fsencode(socket_dir/"b/broker"/("out-cli."+"0"*32+".consolidations.sock"))) <= 107
                assert str(socket_dir/"b/broker/control.sock") in run("--ps")
                # SSH clients with different XDG settings still find this runtime.
                env.pop("XDG_RUNTIME_DIR", None)
                if not release:
                    assert "fixture presentation None\n" in first,first
                    assert "fixture raw diagnostics False" in first,first
                pids=set(private_processes())
                assert pids
                for pid in pids:
                    environ = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
                    assert not any(var.startswith(b"MRC_SOURCE_HANDOFF=") for var in environ), pid
                (ordinary_config/"theme.yaml").write_text("heading: {foreground: green}\n")
                (ordinary_config/"formatting.yaml").write_text("heading_marker: '='\n")
                # Explicit legacy context also consumes the ambient handoff slot
                # without attempting to read an unrelated, expired file.
                env["MRC_SOURCE_HANDOFF"] = str(root/"expired-handoff")
                try:
                    again=run(*args,lines="/detach\n")
                finally:
                    env.pop("MRC_SOURCE_HANDOFF")
                assert "wizard local: /Gråbo" in again and set(private_processes())==pids,again
                assert "Using built-in CLI appearance." not in again,again
                custom=root/"custom-cli"
                custom.mkdir()
                (custom/"theme.yaml").write_text("invalid: [")
                custom_entry=root/"ordinary.yaml"
                custom_entry.write_text(json.dumps({"paths":{"config":str(custom),"data":str(root/"od"),"state":str(root/"os")}}))
                env["MRC_SOURCE_HANDOFF"] = str(root/"expired-handoff")
                try:
                    global_attach=run("--ordinary-config-path",str(custom_entry),"--diagnostics",lines="/detach\n")
                finally:
                    env.pop("MRC_SOURCE_HANDOFF")
                assert "wizard global" in global_attach,global_attach
                if release:
                    assert "Using built-in CLI appearance." not in global_attach,global_attach
                else:
                    assert str(custom/"theme.yaml") not in global_attach,global_attach
                    assert "fixture raw diagnostics True" in global_attach,global_attach
                private_bin=root/"d/mrc-wizard/runtime/bin"
                assert private_bin.is_dir() and not (root/"d/mrc-wizard/releases").exists()
                gdb=str(root/"s/mrc-wizard/goals.sqlite")
                goals=[invoke(private_bin/"mrc-goal","goal_get",{"goal":{"name":"/wizard/"+g}},
                              {"database_path":gdb})["goal"] for g in (target_id,"global")]
                assert goals[0]["scope_id"]!=goals[1]["scope_id"]
                def named_open(entry, goal=None):
                    handoff = root/"switch.json"
                    info = dict(version=1, entry_name="bunny", entry_path=str(entry), goal=goal)
                    handoff.write_text(json.dumps(info))
                    env["MRC_SOURCE_HANDOFF"] = str(handoff)
                    try:
                        return run(lines="/detach\n")
                    finally:
                        env.pop("MRC_SOURCE_HANDOFF")
                        handoff.unlink()

                def private_goal(name):
                    return invoke(private_bin/"mrc-goal","goal_get",{"goal":{"name":name}},
                                  {"database_path":gdb})["goal"]

                registry.write_text(json.dumps({"default":"ordinary","runtimes":{"ordinary":{
                    "entry":str(cfg_custom),"launcher":str(marker_bin)}}}))
                try:
                    assert "wizard global" in run("--ordinary-config-path",str(cfg_custom),lines="/detach\n")
                    instructions = private_goal("/wizard/global")["instructions"]
                    line = next(s for s in instructions.splitlines() if s.startswith("Ordinary installer command: "))
                    assert shlex.split(line.partition(": ")[2]) == [str(bundle),"--install-ordinary","--ordinary-config-path",str(cfg_custom)]
                finally:
                    registry.write_bytes(original)
                assert "wizard global" in named_open(custom_entry)
                assert "Ordinary installer command:" not in private_goal("/wizard/global")["instructions"]
                assert private_goal("/wizard/global")["id"] == goals[1]["id"]
                assert "wizard local:" in named_open(custom_entry, ctx["goal"])
                source_key = uuid.uuid5(uuid.NAMESPACE_URL, str(custom_entry))
                named = private_goal(f"/wizard/{source_key}/{target_id}")
                assert named["scope_id"] != goals[0]["scope_id"]
                if release:
                    check_two_global_clients(bundle,env,root,cfg_custom,custom_entry,private_goal)
                if not release:
                    assert not any(g["name"] == f"/wizard/{source_key}/global"
                                   for g in json.loads(Path(gdb).read_text()).values())
                    source_db = root/"bunny-goals.json"
                    source_db.write_text(json.dumps({target_id: dict(ctx["goal"], runtime_ref="ordinary")}))
                    (custom/"goal.json").write_text(json.dumps({"database_path": str(source_db)}))
                    result = run("--ordinary-config-path",str(custom_entry),"--goal-id",target_id,lines="/detach\n")
                    assert f"fixture attach {named['id']} " in result, result
                    assert private_goal(f"/wizard/{source_key}/{target_id}")["scope_id"] == named["scope_id"]
                    assert private_goal(f"/wizard/{target_id}")["scope_id"] == goals[0]["scope_id"]
                if not release:
                    paths=goals[0]["inline_tool_profiles"][0]["definition"]["tool_binaries"]
                    assert {"mrc-tool-tmux","mrc-run-scratch","mrc-goal-scratch","mrc-tool-compare"} <= {Path(exe).name for exe in paths}
                    assert [Path(exe).name for exe in paths[:3]] == ["mrc-tool-exec", "mrc-tool-files", "mrc-tool-inform"]
                    bound=paths[3:]
                    old=dict(os.environ);os.environ.update(env)
                    try:
                        routes={}
                        for exe in bound:
                            desc=invoke(Path(exe),"describe_tools",{}, {})["tools"][0]
                            if "state_history" not in desc["name"]: continue
                            routes[desc["name"]]=invoke(Path(exe),desc["name"],{"scope_id":"override"}, {})
                        assert routes["mrc_state_history_index"]=={"db":str(ordinary_db),"scope":"ordinary-scope"}
                        assert routes["wizard_state_history_index"]=={"db":str(root/"s/mrc-wizard/history.sqlite"),
                                                                    "scope":goals[0]["scope_id"]}
                    finally:
                        os.environ.clear();os.environ.update(old)
                assert not ordinary_db.exists()
                if not release:
                    (root/"hold-client").touch()
                    with subprocess.Popen([bundle], env=env, stdin=subprocess.DEVNULL,
                                          stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as attached:
                        for _ in range(100):
                            if (root/"client-ready").exists():
                                break
                            assert attached.poll() is None, attached.stderr.read()
                            time.sleep(.05)
                        assert (root/"client-ready").exists()
                        assert "clients and services stopped" in run("--stop")
                        attached.wait(timeout=5)
                        assert attached.returncode != 0
                    (root/"hold-client").unlink()
                    # Force replacement, rather than identical-manifest reuse.
                    assert "Verified" in run("--reinstall", lines="\n")
                else:
                    assert "clients and services stopped" in run("--stop")
                assert not (root/"s/mrc-wizard/host.sock").exists()
                assert not (socket_dir/"gate.sock").exists()
                assert not list((socket_dir/"b/broker").glob("*.sock"))
                assert (root/"s/mrc-wizard/goals.sqlite").exists()
                assert "clients and services stopped" in run("--stop")
                for _ in range(80):
                    if not private_processes():
                        break
                    time.sleep(.05)
            # A valid ordinary entry on disk must not be guessed when the
            # collection itself is broken. Preserve the operator's exact bytes.
            registry = ordinary_config/"runtimes.yaml"
            broken_registry = b"default: missing\nruntimes: {}\n"
            registry.write_bytes(broken_registry)
            (ordinary_config/"config.yaml").write_text(json.dumps({"paths":{
                "config":str(ordinary_config), "data":str(root/"ordinary-data"), "state":str(root/"ordinary-state")}}))
            env["MRC_SOURCE_HANDOFF"] = str(root/"expired-handoff")
            try:
                for invalid in [b"runtimes: [", broken_registry]:
                    registry.write_bytes(invalid)
                    status = fail("--ps")
                    assert "Wizard" in status and "broker" in status and str(registry) in status, status
                    assert "clients and services stopped" in run("--stop")
                    assert registry.read_bytes() == invalid
                repair = subprocess.run([bundle,"--install","--yes"],env=env,input="\n",text=True,capture_output=True,timeout=60)
                assert repair.returncode == 0 and "Verified" in repair.stdout, repair
                assert "registration skipped" in repair.stderr and str(registry) in repair.stderr
            finally:
                env.pop("MRC_SOURCE_HANDOFF")
            assert "Cannot select the source" in fail("--goal-id",target_id)
            if not without_sockets:
                recovered = subprocess.run([bundle],env=env,input="/detach\n",text=True,capture_output=True,timeout=60)
                assert recovered.returncode == 0 and "wizard global" in recovered.stdout, recovered
                assert str(registry) in recovered.stderr and "--ordinary-config-path" in recovered.stderr
                global_goal = private_goal("/wizard/global")
                assert global_goal["id"] == goals[1]["id"]
                bindings = global_goal["inline_tool_profiles"][0]["definition"]["tool_binaries"][3:]
                prefixes = {json.loads(Path(exe + ".json").read_text())["prefix"] for exe in bindings}
                assert prefixes == {"wizard_"}, prefixes
                assert "wizard local:" in named_open(custom_entry, ctx["goal"])
                assert "wizard global" in run("--ordinary-config-path",str(custom_entry),lines="/detach\n")
                assert "clients and services stopped" in run("--stop")
            assert registry.read_bytes() == broken_registry
            saved=root/"s/mrc-wizard/goals.sqlite"
            before=saved.read_bytes()
            override=cfg/"runtime.json"
            override.write_bytes((private_bin.parent/"runtime.json").read_bytes().replace(b"gpt-6.1-sol",b"custom-model"))
            snapshot=override.read_bytes()
            with subprocess.Popen([bundle, "--uninstall"], env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as waiting:
                prompt = b""
                while not prompt.endswith(b"[y/N] "):
                    byte = waiting.stdout.read(1)
                    assert byte, prompt
                    prompt += byte
                waiting.send_signal(signal.SIGINT)
                _, err = waiting.communicate(timeout=5)
                assert waiting.returncode == 130 and b"Interrupted." in err and private_bin.exists()
            assert "Removed" not in run("--uninstall",lines="\n")
            with (root/"d/mrc-wizard/runtime.lock").open("a") as busy:
                import fcntl
                fcntl.flock(busy,fcntl.LOCK_SH)
                assert f"\n    {bundle} --stop" in fail("--uninstall","--yes")
            extra=private_bin.parent/"user-notes"
            extra.write_text("keep")
            assert "Unexpected file" in fail("--uninstall","--yes")
            assert "Unexpected file" in fail("--install","--yes")
            assert extra.read_text()=="keep"
            extra.unlink()
            transcript=run("--uninstall",lines="y\n")
            assert "Removed   bin/mrc-cli" in transcript and "Delete this file manually" in transcript
            assert not private_bin.exists() and saved.read_bytes()==before and override.read_bytes()==snapshot
            assert (cfg/"auth-base/mrc/auth/fixture-account").read_text()=="fixture"
            assert "--install" in fail()
            assert "custom-model responded" in run("--install",lines="\n")
            assert saved.read_bytes()==before and override.read_bytes()==snapshot
            override.write_text("{")
            assert str(override) in fail("--install",lines="\n")
            assert override.read_text()=="{"
            override.write_bytes(snapshot)
            # Resume the detached tree after an interrupted removal.
            pending=private_bin.parent.with_name(".runtime-removal")
            private_bin.parent.rename(pending)
            (pending/"bin/mrc-cli").unlink()
            assert "--uninstall" in fail("--install","--yes")
            assert "Removed" in run("--uninstall","--yes")
            assert not pending.exists() and saved.read_bytes()==before
            assert registry.read_bytes() == broken_registry
            print("PASS uninstall, retention, override, repair and interrupted-removal recovery")
            if not without_sockets:
                print("PASS private attachment, retained Goal identity, global/local separation")
        finally:
            for pid in private_processes():
                try: os.kill(pid,signal.SIGTERM)
                except ProcessLookupError: pass
            for _ in range(40):
                if not private_processes(): break
                time.sleep(.05)
            record=root/"s/mrc-wizard/socket-paths.json"
            if record.exists() and not private_processes():
                shutil.rmtree(json.loads(record.read_text())["directory"])


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release-bin",type=Path)
    parser.add_argument("--without-sockets",action="store_true")
    parser.add_argument("--socket-layout", choices=("xdg", "ssh", "long"), default="xdg")
    parser.add_argument("--packer", type=Path, help="path to the built wizard-pack executable")
    args=parser.parse_args()
    target = subprocess.check_output(["make", "-s", "print-target-dir"], cwd=ROOT, text=True).strip()
    PACKER = (args.packer or Path(target)/"release/wizard-pack").resolve()
    main(args.release_bin,args.without_sockets,args.socket_layout)
