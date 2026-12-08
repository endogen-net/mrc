#!/usr/bin/env python3
"""Isolated Execute -> Goal tools -> Gate -> Goal acceptance. No personal stores/services."""
import json
import pathlib
import subprocess
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
TRACE = "12345678-1234-4234-8234-123456789abc"


def request(op, inp=None, cfg=None):
    return dict(protocol="mrc-component", version=1, trace_id=TRACE,
                request_id="test", operation=op, input=inp or {}, config=cfg or {})


def invoke(binary, req):
    p = subprocess.run([str(binary), "invoke"], input=(json.dumps(req)+"\n").encode(),
                       capture_output=True, timeout=20)
    product = json.loads(p.stdout) if p.stdout else None
    errors = [json.loads(line) for line in p.stderr.splitlines()]
    if product:
        assert product["trace_id"] == TRACE and product["request_id"] == "test"
    return p.returncode, product, errors


def main():
    bins = dict(goal=ROOT/"components/goal/target/debug/mrc-goal",
                gate=ROOT/"components/runtime-gate/target/debug/mrc-runtime-gate",
                execute=ROOT/"components/execute/target/debug/mrc-execute",
                adapter=ROOT/"components/execute/target/debug/mrc-runtime-invoke",
                tool=ROOT/"components/tools/goal/target/debug/mrc-tool-goal")
    for binary in bins.values():
        assert binary.is_file(), binary
    with tempfile.TemporaryDirectory(prefix="mrc-goal-paths-") as directory:
        d = pathlib.Path(directory)
        database, gate_socket = d/"goals.db", d/"gate.sock"
        cfg = dict(database_path=str(database))
        assert invoke(bins["goal"], request("database_init", cfg=cfg))[0] == 0
        created = invoke(bins["goal"], request("goal_create", dict(definition=dict(
            name="/projects/test", instructions="test", scope_id="test", runtime_ref="test", locations=[])), cfg))
        assert created[0] == 0, created
        goal_id = created[1]["result"]["goal"]["id"]
        binding = dict(database_path=str(database), current_goal=dict(id=goal_id), timeout_seconds=5)
        tool_cfg = dict(runtime_gate=dict(adapter_binary=str(bins["adapter"]), socket_path=str(gate_socket)), goal=binding)
        discovery = subprocess.run([str(bins["tool"]), "describe", "--json"], capture_output=True, timeout=5)
        assert discovery.returncode == 0 and json.loads(discovery.stdout)["component"]["id"] == "mrc-tool-goal"
        tools = invoke(bins["tool"], request("describe_tools"))
        assert tools[0] == 0 and len(tools[1]["result"]["tools"]) == 14, tools
        assert all(t["runtime_target"] == "goal" for t in tools[1]["result"]["tools"])
        config = d/"gate.json"
        config.write_text(json.dumps(dict(socket_path=str(gate_socket), targets={"goal":dict(
            command=str(bins["goal"]), args=["invoke"], cwd=None)}, max_connections=4, max_timeout_seconds=30, exports=[])))
        with open(d/"gate.log", "wb") as log:
            gate = subprocess.Popen([str(bins["gate"]), "serve", "--config", str(config)], stdout=log, stderr=log)
            try:
                deadline = time.monotonic()+10
                while not gate_socket.exists():
                    assert gate.poll() is None and time.monotonic() < deadline
                    time.sleep(.02)

                def call(op, inp=None):
                    reply = invoke(bins["tool"], request(op, inp, tool_cfg))
                    assert reply[0] == 0 and not reply[2], reply
                    return reply[1]["result"]

                assert call("goal_get")["goal"]["id"] == goal_id
                revision = call("goal_get")["goal"]["revision"]
                commands = [dict(name="archive", purpose="Build archive", key="ctrl+1", command="make dist")]
                saved_commands = call("goal_commands_set", dict(expected_revision=revision, commands=commands))["goal"]
                assert saved_commands["commands"] == commands and saved_commands["revision"] == revision + 1
                revision = saved_commands["revision"]
                saved = call("goal_active_set", dict(active=False, expected_revision=revision))["goal"]
                assert saved["active"] is False and saved["revision"] == revision + 1
                assert call("goal_list")["entries"] == []
                assert call("goal_list", dict(status="inactive"))["entries"][0] == saved
                assert call("goal_get")["goal"] == saved
                stale = invoke(bins["tool"], request("goal_active_set", dict(active=True, expected_revision=revision), tool_cfg))
                assert stale[0] == 1 and stale[2][-1]["code"] == "conflict", stale
                restored = call("goal_active_set", dict(active=True, expected_revision=revision+1))["goal"]
                assert restored["active"] is True and restored["revision"] == revision+2
                print("PASS model-facing deactivation, filtered listing, stale revision rejection and reactivation")

                assert call("goal_get", dict(goal=dict(name="/projects/test")))["goal"]["id"] == goal_id
                page = call("goal_list", dict(limit=1))
                assert page["entries"][0]["id"] == goal_id
                definition = dict(name="/projects/second", instructions="Unicode λ", scope_id="test", runtime_ref="test",
                                  locations=[dict(host="z-host", path="/z"), dict(host="a-host", path="/a")], model="test-model", reasoning_effort="low", account="test-account")
                second = call("goal_create", dict(definition=definition))["goal"]
                assert second["revision"] == 0 and second["active"] is True
                duplicate = invoke(bins["tool"], request("goal_create", dict(definition=definition), tool_cfg))
                assert duplicate[0] == 1 and duplicate[1]["result"]["result_complete"] is False, duplicate
                second_path = call("goal_path_add", dict(goal=dict(id=second["id"]),
                                   definition=dict(path="/metadata-only", working_directory=False)))["entry"]
                before_update = call("goal_get", dict(goal=dict(id=second["id"])))["goal"]
                inactive = call("goal_active_set", dict(goal=dict(id=second["id"]), active=False, expected_revision=before_update["revision"]))["goal"]
                definition = dict(definition, name="/projects/renamed", instructions="replacement λ")
                for key in ["model", "reasoning_effort", "account"]:
                    definition.pop(key)
                renamed = call("goal_update", dict(goal=dict(name="/projects/second"), definition=definition,
                                                   expected_revision=inactive["revision"]))["goal"]
                assert renamed["id"] == second["id"] and renamed["revision"] == inactive["revision"] + 1
                assert renamed["active"] is False
                assert call("goal_path_get", dict(goal=dict(id=second["id"]), path_id=second_path["id"]))["entry"] == second_path
                assert all(renamed.get(k) is None for k in ["model", "reasoning_effort", "account"])
                stale = invoke(bins["tool"], request("goal_update", dict(goal=dict(id=second["id"]),
                               definition=dict(definition, instructions="must not save"), expected_revision=0), tool_cfg))
                assert stale[0] == 1 and stale[2][-1]["code"] == "conflict", stale
                assert call("goal_get", dict(goal=dict(id=second["id"])))["goal"] == renamed
                call("goal_active_set", dict(goal=dict(id=second["id"]), active=True, expected_revision=renamed["revision"]))
                missing_guard = invoke(bins["tool"], request("goal_update", dict(definition=definition), tool_cfg))
                assert missing_guard[0] == 2 and missing_guard[1]["result"]["result_complete"] is False
                print("PASS model Goal create, rename, full replacement, optional-setting clearing and revision conflict")
                page = call("goal_list", dict(limit=1))
                assert page["next_after_id"] is not None
                following = call("goal_list", dict(limit=1, after_id=page["next_after_id"]))
                assert following["entries"][0]["id"] != page["entries"][0]["id"]
                assert following["next_after_id"] is None
                assert call("goal_path_list")["entries"] == []
                local_path = d/"not-created"
                local = call("goal_path_add", dict(definition=dict(path=str(local_path), working_directory=True)))["entry"]
                remote = call("goal_path_add", dict(definition=dict(path="web:/var/www/test", working_directory=False,
                                                                  description="Live website directory")))["entry"]
                changed = call("goal_path_update", dict(path_id=remote["id"], definition=dict(path="/srv/test", working_directory=True)))["entry"]
                assert changed["id"] == remote["id"]
                assert not call("goal_path_get", dict(path_id=local["id"]))["entry"]["working_directory"]
                assert not local_path.exists()
                missing = invoke(bins["tool"], request("goal_path_get", dict(path_id="missing"), tool_cfg))
                assert missing[0] == 1 and missing[2][-1]["code"] == "not_found", missing
                assert missing[1]["result"]["result_complete"] is False
                assert call("goal_path_remove", dict(path_id=remote["id"])) == dict(deleted=1)
                assert not call("goal_path_list")["entries"][0]["working_directory"]
                print("PASS real Gate path CRUD, working-directory replacement, failure propagation and metadata-only effects")

                execute_cfg = dict(paths=[str(bins["tool"])], runtime=dict(gate_sockets=dict(goal=str(gate_socket))),
                                   tool_config={str(bins["tool"]): dict(goal=binding)})
                described = invoke(bins["execute"], request("describe", cfg=execute_cfg))
                assert described[0] == 0, described
                catalog = described[1]["result"]["discovery"]["catalog"]
                assert {r["description"]["name"] for r in catalog["registrations"]} == {
                    tool["name"] for tool in tools[1]["result"]["tools"]
                }
                execute_cfg.update(catalog=catalog, paths=[])
                revision = call("goal_get")["goal"]["revision"]
                status_command = dict(name="status", purpose="Show status", command="git status", key="f8")
                edited = invoke(bins["execute"], request("execute", dict(calls=[
                    dict(id="save-command", name="goal_command_set",
                         arguments=dict(command=status_command, expected_revision=revision))
                ]), execute_cfg))
                assert edited[0] == 0, edited
                assert call("goal_get")["goal"]["commands"] == commands + [status_command]
                removed = invoke(bins["execute"], request("execute", dict(calls=[
                    dict(id="remove-command", name="goal_command_remove",
                         arguments=dict(name="status", expected_revision=revision+1))
                ]), execute_cfg))
                assert removed[0] == 0, removed
                assert call("goal_get")["goal"]["commands"] == commands
                # Exercise the new tools via Execute's retained catalog too.
                executable_definition = dict(name="/projects/execute-created", instructions="Execute routing", locations=[],
                                             scope_id="test", runtime_ref="test")
                managed = invoke(bins["execute"], request("execute", dict(calls=[
                    dict(id="create", name="goal_create", arguments=dict(definition=executable_definition)),
                    dict(id="update", name="goal_update", arguments=dict(goal=dict(name=executable_definition["name"]),
                         definition=dict(executable_definition, instructions="updated through Execute"), expected_revision=0))
                ]), execute_cfg))
                assert managed[0] == 0, managed
                assert call("goal_get", dict(goal=dict(name=executable_definition["name"])))["goal"]["instructions"] == "updated through Execute"

                executed = invoke(bins["execute"], request("execute", dict(calls=[dict(
                    id="paths", name="goal_path_list", arguments={}), dict(id="goals", name="goal_list", arguments={}),
                    dict(id="definition", name="goal_get", arguments={})]), execute_cfg))
                assert executed[0] == 0 and local["id"] in json.dumps(executed[1]), executed
                revision = call("goal_get")["goal"]["revision"]
                lifecycle = invoke(bins["execute"], request("execute", dict(calls=[
                    dict(id="deactivate", name="goal_active_set", arguments=dict(active=False, expected_revision=revision)),
                    dict(id="reactivate", name="goal_active_set", arguments=dict(active=True, expected_revision=revision+1))
                ]), execute_cfg))
                assert lifecycle[0] == 0, lifecycle
                assert call("goal_get")["goal"]["active"] is True
                assert call("goal_get")["goal"]["revision"] == revision+2
                print("PASS unchanged Execute discovery, routed paths, revisioned tool selection and reversible Goal status batch")

                # A schema-valid empty selector without a trusted binding must be
                # returned to the model, not promoted to a fatal transport error.
                unbound = dict(binding)
                unbound.pop("current_goal")
                unbound_cfg = dict(tool_cfg, goal=unbound)
                rejected = invoke(bins["tool"], request("goal_get", cfg=unbound_cfg))
                assert rejected[0] == 2, rejected
                assert rejected[1]["result"]["result_complete"] is False, rejected
                assert rejected[1]["result"]["error"]["message"] == "explicit goal or trusted current goal required", rejected
                assert rejected[2][-1]["outcome"] == "rejected" and "settlement" not in rejected[2][-1], rejected
                execute_cfg["tool_config"] = {str(bins["tool"]): dict(goal=unbound)}
                recovered = invoke(bins["execute"], request("execute", dict(calls=[
                    dict(id="unbound", name="goal_get", arguments={}),
                    dict(id="explicit", name="goal_get", arguments=dict(goal=dict(id=goal_id)))
                ]), execute_cfg))
                assert recovered[0] == 0 and "explicit goal or trusted current goal required" in json.dumps(recovered[1]), recovered
                assert goal_id in json.dumps(recovered[1]) and len(recovered[1]["result"]["batch"]["results"]) == 2, recovered
                malformed = request("goal_get", cfg=unbound_cfg)
                malformed["unknown"] = True
                invalid = invoke(bins["tool"], malformed)
                assert invalid[0] == 2 and invalid[1] is None, invalid
                print("PASS missing-selector rejection product, continued Execute batch and strict envelope rejection")
            finally:
                gate.terminate()
                try:
                    gate.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    gate.kill()
                    gate.wait(timeout=5)


if __name__ == "__main__":
    main()
