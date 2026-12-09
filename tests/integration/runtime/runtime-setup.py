#!/usr/bin/env python3
"""Isolated runtime profile tools -> Gate -> Setup and Execute catalog integration."""
import json
import pathlib
import subprocess
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[3]
TRACE = "12345678-1234-4234-8234-123456789abc"


def request(op, inp=None, cfg=None):
    return dict(protocol="mrc-component", version=1, trace_id=TRACE,
                request_id="test", operation=op, input=inp or {}, config=cfg or {})


def invoke(binary, req):
    p = subprocess.run([str(binary), "invoke"], input=(json.dumps(req)+"\n").encode(),
                       capture_output=True, timeout=25)
    product = json.loads(p.stdout) if p.stdout else None
    errors = [json.loads(line) for line in p.stderr.splitlines()]
    if product:
        assert product["trace_id"] == TRACE and product["request_id"] == "test"
    return p.returncode, product, errors


def main():
    bins = dict(setup=ROOT/"components/setup/target/debug/mrc-setup",
                gate=ROOT/"components/runtime-gate/target/debug/mrc-runtime-gate",
                execute=ROOT/"components/execute/target/debug/mrc-execute",
                adapter=ROOT/"components/execute/target/debug/mrc-runtime-invoke",
                tool=ROOT/"components/tools/setup/target/debug/mrc-tool-setup")
    for binary in bins.values():
        assert binary.is_file(), binary
    with tempfile.TemporaryDirectory(prefix="mrc-runtime-profiles-") as directory:
        d = pathlib.Path(directory)
        profiles, gate_socket = d/"profiles", d/"gate.sock"
        profiles.mkdir()
        tool_profiles = d/"tool-profiles"
        tool_profiles.mkdir()
        binding = dict(directory=str(profiles), tool_directory=str(tool_profiles), timeout_seconds=5)
        tool_cfg = dict(runtime_gate=dict(adapter_binary=str(bins["adapter"]), socket_path=str(gate_socket)), setup=binding)
        discovery = subprocess.run([str(bins["tool"]), "describe", "--json"], capture_output=True, timeout=5)
        assert discovery.returncode == 0 and json.loads(discovery.stdout)["component"]["id"] == "mrc-tool-setup"
        tools = invoke(bins["tool"], request("describe_tools"))
        names = {"runtime_profile_"+op for op in ("list", "get", "create", "update", "delete")}
        names |= {"tool_profile_"+op for op in ("list", "get", "create", "replace", "delete")}
        assert tools[0] == 0 and {t["name"] for t in tools[1]["result"]["tools"]} == names, tools
        assert all(t["runtime_target"] == "setup" for t in tools[1]["result"]["tools"])
        config = d/"gate.json"
        config.write_text(json.dumps(dict(socket_path=str(gate_socket), targets={"setup":dict(
            command=str(bins["setup"]), args=["invoke"], cwd=None)}, max_connections=4, max_timeout_seconds=30, exports=[])))
        with open(d/"gate.log", "wb") as log:
            gate = subprocess.Popen([str(bins["gate"]), "serve", "--config", str(config)], stdout=log, stderr=log)
            try:
                deadline = time.monotonic()+10
                while not gate_socket.exists():
                    assert gate.poll() is None and time.monotonic() < deadline
                    time.sleep(.02)

                def call(op, inp=None):
                    reply = invoke(bins["tool"], request("runtime_profile_"+op, inp, tool_cfg))
                    assert reply[0] == 0 and not reply[2], reply
                    return reply[1]["result"]

                assert call("list")["profiles"] == []
                tool_document = json.loads((ROOT/"tests/components/setup/fixtures/tools.json").read_text())
                tool_document["tool_config"][next(iter(tool_document["tool_config"]))]["note"] = "Original λ content"
                original = (json.dumps(tool_document, ensure_ascii=False)+"\n").encode()
                (tool_profiles/"inspect.json").write_bytes(original)
                (tool_profiles/"removed").mkdir()
                (tool_profiles/"removed"/"old.json").write_bytes(original)
                tool_before = {str(p.relative_to(tool_profiles)): p.read_bytes() for p in tool_profiles.rglob("*") if p.is_file()}
                for operation, inp in [("tool_profile_list", {}), ("tool_profile_get", {"name":"inspect"})]:
                    reply = invoke(bins["tool"], request(operation, inp, tool_cfg))
                    assert reply[0] == 0 and not reply[2], reply
                    result = reply[1]["result"]
                    if operation.endswith("list"):
                        assert result["profiles"] == ["inspect"], result
                    else:
                        assert result["document"] == tool_document and result["definition"] == tool_document, result
                        assert len(result["revision"]) == 64
                missing_tool = invoke(bins["tool"], request("tool_profile_get", {"name":"missing"}, tool_cfg))
                assert missing_tool[0] == 1 and missing_tool[2][-1]["code"] == "input_read_failed", missing_tool
                after = {str(p.relative_to(tool_profiles)): p.read_bytes() for p in tool_profiles.rglob("*") if p.is_file()}
                assert after == tool_before
                print("PASS tool-profile list/get through Gate, distinct collections, complete Unicode documents, missing profile, unchanged bytes")
                doc = json.loads((ROOT/"tests/components/setup/fixtures/runtime.json").read_text())
                # Deliberately nonexistent executable paths: CRUD must never invoke them.
                doc["auth_endpoint"]["command"] = str(d/"must-not-run-auth")
                created = call("create", dict(name="test", document=doc))
                assert call("get", dict(name="test")) == created
                assert call("list")["profiles"] == ["test"]
                assert created["metadata"]["created_at_ms"] > 0
                doc = created["document"]
                doc["execution"]["settings"]["model"] = "updated-model"
                args = dict(name="test", expected_revision=created["revision"], document=doc)
                updated = call("update", args)
                assert updated["runtime"]["execution"]["settings"]["model"] == "updated-model"
                stale = invoke(bins["tool"], request("runtime_profile_update", args, tool_cfg))
                assert stale[0] == 1 and stale[2][-1]["code"] == "conflict", stale
                args["expected_revision"] = updated["revision"]
                args["document"]["unexpected"] = True
                invalid = invoke(bins["tool"], request("runtime_profile_update", args, tool_cfg))
                assert invalid[0] == 1 and invalid[2][-1]["code"] == "input_invalid", invalid
                assert call("get", dict(name="test")) == updated
                before = (profiles/"test.json").read_bytes()
                removed = call("delete", dict(name="test"))
                archive = pathlib.Path(removed["archived_path"])
                assert archive.parent == profiles/"removed" and archive.read_bytes() == before
                assert not (profiles/"test.json").exists() and call("list")["profiles"] == []
                missing = invoke(bins["tool"], request("runtime_profile_get", dict(name="test"), tool_cfg))
                assert missing[0] == 1 and missing[2][-1]["code"] == "input_read_failed", missing
                print("PASS five runtime profile tools through real Gate, validation, stale revisions, exact soft-delete archive and errors")

                execute_cfg = dict(paths=[str(bins["tool"])], runtime=dict(gate_sockets=dict(setup=str(gate_socket))),
                                   tool_config={str(bins["tool"]): dict(setup=binding)})
                described = invoke(bins["execute"], request("describe", cfg=execute_cfg))
                assert described[0] == 0, described
                catalog = described[1]["result"]["discovery"]["catalog"]
                assert len(catalog["registrations"]) == 10
                execute_cfg.update(catalog=catalog, paths=[])
                executed = invoke(bins["execute"], request("execute", dict(calls=[dict(
                    id="profiles", name="runtime_profile_list", arguments={})]), execute_cfg))
                assert executed[0] == 0 and '"profiles": []' in json.dumps(executed[1]), executed
                inspected = invoke(bins["execute"], request("execute", dict(calls=[dict(
                    id="tool-profile", name="tool_profile_get", arguments={"name":"inspect"})]), execute_cfg))
                assert inspected[0] == 0 and "Original" in json.dumps(inspected[1]), inspected
                assert {str(p.relative_to(tool_profiles)): p.read_bytes() for p in tool_profiles.rglob("*") if p.is_file()} == tool_before
                print("PASS Execute discovery, retained catalog and tool-profile get through Setup Gate routing")

                def tool_execute(op, arguments, expected_error=None):
                    reply = invoke(bins["execute"], request("execute", dict(calls=[dict(
                        id="manage-tool-profile", name="tool_profile_"+op, arguments=arguments)]), execute_cfg))
                    results = reply[1]["result"]["batch"]["results"]
                    result = results[0]
                    if expected_error is None:
                        assert reply[0] == 0 and result["status"] == "completed", result
                        assert result["response"]["result"].get("result_complete") is not False, result
                    else:
                        terminal = result["exchange"]["observed_reports"]["terminal_summary"]
                        assert terminal["code"] == expected_error, terminal
                        if result["response"]:
                            assert result["response"]["result"]["result_complete"] is False, result
                        else:
                            assert reply[0] == 1 and result["status"] == "failed", result
                    return result

                # Included mutation tools use the configured collection without a second permission gate.
                def manage(op, inp):
                    tool_execute(op, inp)
                    if op != "delete":
                        reply = invoke(bins["tool"], request("tool_profile_get", dict(name="managed"), tool_cfg))
                        assert reply[0] == 0 and not reply[2], reply
                        return reply[1]["result"]
                created = manage("create", dict(name="managed", document=tool_document))
                saved = (tool_profiles/"managed.json").read_bytes()
                tool_execute("create", dict(name="managed", document=tool_document), expected_error="file_exists")
                assert (tool_profiles/"managed.json").read_bytes() == saved
                changed = json.loads(json.dumps(tool_document))
                changed["tool_config"][next(iter(changed["tool_config"]))]["note"] = "Replaced λ content"
                args = dict(name="managed", expected_revision=created["revision"], document=changed)
                updated = manage("replace", args)
                assert updated["document"] == changed and updated["revision"] != created["revision"]
                saved = (tool_profiles/"managed.json").read_bytes()
                tool_execute("replace", args, expected_error="conflict")
                tool_execute("replace", dict(name="managed", expected_revision=updated["revision"], document={"invalid": True}), expected_error="input_invalid")
                tool_execute("delete", dict(name="managed", directory=str(profiles)), expected_error="invalid_request")
                assert (tool_profiles/"managed.json").read_bytes() == saved
                manage("delete", dict(name="managed"))
                assert not (tool_profiles/"managed.json").exists()
                archives = list((tool_profiles/"removed").glob("managed-*.json"))
                assert len(archives) == 1 and archives[0].read_bytes() == saved
                assert (tool_profiles/"inspect.json").read_bytes() == original
                assert not list(profiles.glob("*.json"))
                print("PASS Execute tool-profile create/replace/delete, direct mutation access, no overwrite, stale/invalid rejection, exact archival, separate collections")

            finally:
                gate.terminate()
                try:
                    gate.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    gate.kill()
                    gate.wait(timeout=5)


if __name__ == "__main__":
    main()
