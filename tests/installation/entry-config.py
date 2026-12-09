#!/usr/bin/env python3
"""Run built components with disposable, disjoint instance roots. No daemon or account needed."""
import json
import os
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

bins = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="mrc-entry-") as tmp:
    root = Path(tmp)
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=str(root/"xdg-config"),
               XDG_DATA_HOME=str(root/"xdg-data"), XDG_STATE_HOME=str(root/"xdg-state"))
    for key in ("MRC_ERROR_SOCKET", "MRC_EMERGENCY_STATE_HOME", "MRC_COMPONENT_BIN_DIRECTORY"):
        env.pop(key, None)

    def call(name, *args, payload=None, ok=True):
        result = subprocess.run([bins/name, *args], env=env, capture_output=True,
                                input=None if payload is None else json.dumps(payload)+"\n",
                                text=True, timeout=15)
        assert (result.returncode == 0) == ok, (name, args, result.returncode, result.stderr)
        return result

    def invoke(name, op, data, config, ok=True):
        payload = dict(protocol="mrc-component",version=1,trace_id=str(uuid.uuid4()),
                       operation=op,input=data,config=config)
        result=call(name, "invoke", payload=payload, ok=ok)
        if ok:
            return json.loads(result.stdout)["result"]

    entry=root/"xdg-config/mrc/config.yaml"
    call("mrc-cli",ok=False)
    assert not entry.exists()
    call("mrc-cli","init-config")
    original=entry.read_bytes()
    call("mrc-cli","init-config")
    assert original==entry.read_bytes()
    assert str(root/"xdg-data/mrc").encode() in original
    config,data,state=(root/s for s in ("profiles and keys","retained","state"))
    config.mkdir()
    paths=dict(config=str(config),data=str(data),state=str(state))
    entry.write_text(json.dumps({"paths":paths}))
    call("mrc-state","init")
    call("mrc-understanding","init")
    assert (data/"state.sqlite").is_file() and (data/"understanding.sqlite").is_file()
    call("mrc-auth","status")
    assert (config/"auth").is_dir()
    invoke("mrc-auth","status",{},{},ok=False)
    invoke("mrc-goal","database_init",{}, {},ok=False)
    assert not (root/"xdg-data/mrc").exists()
    call("mrc-setup","init-profiles")
    bindir=root/"components"
    bindir.mkdir()
    for name in ("exec","files","git","code","artifact","goal","host","broker","understanding","setup","inform","tmux"):
        (bindir/("mrc-tool-"+name)).symlink_to("/bin/true")
    env["PATH"]=str(bindir)+":"+env["PATH"]
    builtin=dict(host=str(root/"hs"),broker=str(root/"bs"),goal_database=str(data/"chosen.sqlite"),
                 runtime_directory=str(config/"runtimes"))
    tool_config=dict(tool_directory=str(config/"tools"),builtin=builtin)
    p=invoke("mrc-setup","tool_profile_get",dict(name="default-tools"),tool_config)
    selected=p["definition"]["tool_config"]
    assert selected[str(bindir/"mrc-tool-goal")]["goal"]["database_path"]==builtin["goal_database"]
    assert selected[str(bindir/"mrc-tool-host")]["host"]["host_socket_path"]==builtin["host"]
    invoke("mrc-setup","tool_profile_get",dict(name="default-tools"),{},ok=False)
    # Observe the actual CLI-to-Goal request without opening a service socket.
    capture=root/"capture.json"
    goal=bindir/"mrc-goal"
    goal.write_text("#!/bin/sh\ncat > \"$MRC_CAPTURE\"\nexit 1\n")
    goal.chmod(0o700)
    env["MRC_CAPTURE"]=str(capture)
    explicit=root/"selected.yaml"
    custom=dict(config=str(root/"second-conf"),data=str(root/"second-data"),state=str(root/"second-state"))
    explicit.write_text(json.dumps({"paths":custom}))
    call("mrc-cli","--config-path",str(explicit),ok=False)
    assert json.loads(capture.read_text())["config"]["database_path"]==str(root/"second-data/goals.sqlite")
    capture.unlink()
    call("mrc-cli","--config-path",str(root/"absent.yaml"),ok=False)
    assert not capture.exists()
    explicit.write_text("paths: {config: /a, data: relative, state: /b}")
    bad=explicit.read_bytes()
    call("mrc-cli","--config-path",str(explicit),"init-config",ok=False)
    assert explicit.read_bytes()==bad and not capture.exists()
    (data/"goals-v4.sqlite").touch()
    call("mrc-cli",ok=False)
    assert not capture.exists()
    (config/"goal.json").write_text(json.dumps({"database_path":str(data/"goals-v4.sqlite")}))
    call("mrc-cli",ok=False)
    assert json.loads(capture.read_text())["config"]["database_path"]==str(data/"goals-v4.sqlite")
    capture.unlink()
    (config/"installation.json").write_text(json.dumps(dict(version=1,host=builtin["host"],
        broker=builtin["broker"],runtime_directory=builtin["runtime_directory"],goal_database=str(data/"another.sqlite"))))
    call("mrc-cli",ok=False)
    assert not capture.exists()
    print("PASS entry creation, retained config, relocation, CLI selection, Goal conflicts, Auth, State, Understanding and Setup bindings")
    # A real packed launcher, a relocated private entry, and no provider call.
    wizard=root/"wizard"
    call("wizard-pack",str(bins),str(wizard),"mrc-auth")
    wizard_entry=root/"xdg-config/mrc-wizard/config.yaml"
    wizard_entry.parent.mkdir(parents=True)
    private={key:str(root/("wizard "+key)) for key in ("config","data","state")}
    wizard_entry.write_text(json.dumps({"paths":private}))
    markers=[Path(private[k])/name for k,name in
             (("config","theme.yaml"),("data","goals.sqlite"),("state","input.jsonl"))]
    for marker in markers:
        marker.parent.mkdir(parents=True)
        marker.write_bytes(b"keep these bytes")
    def manage(*args, ok=True):
        r=subprocess.run([wizard,*args],env=env,input="n\n",text=True,capture_output=True,timeout=15)
        assert (r.returncode==0)==ok,(args,r.stderr)
        return r
    initial=wizard_entry.read_bytes()
    manage("--install")
    runtime=root/"xdg-data/mrc-wizard/runtime"
    assert (runtime/"bin/mrc-auth").is_file()
    (Path(private["config"])/"auth/keep").write_bytes(b"auth marker")
    markers.append(Path(private["config"])/"auth/keep")
    expected={p:p.read_bytes() for p in markers}
    hostile=dict(private,data=str(runtime))
    wizard_entry.write_text(json.dumps({"paths":hostile}))
    manage("--uninstall","--yes",ok=False)
    assert (runtime/"bin/mrc-auth").is_file()
    wizard_entry.write_bytes(initial)
    manage("--install","--yes")
    manage("--uninstall","--yes")
    assert not runtime.exists()
    assert wizard_entry.read_bytes()==initial and all(p.read_bytes()==b for p,b in expected.items())
    print("PASS real Wizard install, update, overlap refusal, uninstall and retained private files")
