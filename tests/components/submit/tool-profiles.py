#!/usr/bin/env python3
"""Real Setup + Submit, two Goals sharing one runtime; no provider or daemon calls."""
import copy
import json
import os
import pathlib
import subprocess
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[3] / 'components'
TRACE = "12345678-1234-4234-8234-123456789abc"
TARGET = os.environ.get("CARGO_TARGET_DIR")
SETUP = pathlib.Path(TARGET) / "debug/mrc-setup" if TARGET else ROOT / "setup/target/debug/mrc-setup"
SUBMIT = pathlib.Path(TARGET) / "debug/mrc-submit" if TARGET else ROOT / "submit/target/debug/mrc-submit"


def invoke(binary, operation, inp, config=None, expected_error=None):
    request = dict(protocol="mrc-component", version=1, trace_id=TRACE,
                   request_id="test", operation=operation, input=inp, config=config or {})
    result = subprocess.run([str(binary), "invoke"], input=json.dumps(request)+"\n",
                            text=True, capture_output=True, timeout=15)
    if expected_error is not None:
        assert result.returncode != 0 and not result.stdout, result
        records = [json.loads(line) for line in result.stderr.splitlines()]
        error, = [r for r in records if r.get("component") == "mrc-submit"
                  and r.get("disposition") == "terminal" and r.get("request_id") == "test"]
        assert error["code"] == expected_error, error
        return error
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def main():
    with tempfile.TemporaryDirectory(prefix="mrc-tool-profiles-") as tmp:
        directory = pathlib.Path(tmp)
        profiles, tools = directory / "runtimes", directory / "tools"
        profiles.mkdir()
        run = directory / "run.py"
        run.write_text("import json,sys\nr=json.loads(sys.stdin.readline());print(json.dumps(r))\n")
        goal = directory / "goal.py"
        goal.write_text("""import json,sys
r=json.loads(sys.stdin.readline());id=r['input']['goal']['id']
g=dict(id=id,revision=1,name='/tests/'+id,instructions='test',scope_id=id,runtime_ref='shared',locations=[],account='fixture',model='fixture',reasoning_effort='low')
result=dict(goal=g) if r['operation']=='goal_get' else dict(goal_id=id,entries=[])
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
""")
        endpoint = lambda path: dict(command="/usr/bin/python3", args=[str(path)])
        runtime = json.loads((ROOT / "../tests/components/setup/fixtures/runtime.json").read_text())
        runtime.update(context=None, account="fixture", launch_cwd=str(directory), run_endpoint=endpoint(run))
        runtime["tool_directory"] = str(tools)
        runtime["tool_profiles"] = []
        expected_config = {}
        for name in ("development", "writing"):
            path = "/executor/" + name
            definition = dict(tool_binaries=[path], tool_config={path: dict(option=name)})
            saved = invoke(SETUP, "tool_profile_create", dict(directory=str(tools), name=name, document=definition))["result"]
            runtime["tool_profiles"].append(dict(name=name, expected_revision=saved["revision"]))
            expected_config.update(definition["tool_config"])
        original = copy.deepcopy(runtime)
        invoke(SETUP, "profile_create", dict(directory=str(profiles), name="shared", document=runtime))
        for name in ("development", "writing"):
            prepared = invoke(SUBMIT, "run", dict(
                selection=dict(type="goal", endpoint=endpoint(goal), config={}, goal=dict(id="goal-"+name)),
                runtime=dict(type="profile", directory=str(profiles), name=None),
                prompt="hello"), dict(setup_endpoint=dict(command=str(SETUP), args=["invoke"]),
                                     auth_endpoint=dict(command="/never-auth", args=[]),
                                     consolidate_endpoint=dict(command="/never-consolidate", args=[])))
            assert prepared["operation"] == "run"
            assert prepared["config"]["tool_binaries"] == list(expected_config)
            assert prepared["config"]["tool_config"] == expected_config
            assert prepared["config"]["turn_endpoint"] == original["execution"]["turn_endpoint"]
            assert not any(key in prepared["config"] for key in ("tools", "tool_profile", "runtime_profile"))
            assert prepared["input"]["items"][0]["message"]["content"] == "hello"
        # Composition is owned by Submit, reading real Setup products, not profile files.
        definitions = {
            "base": dict(tool_binaries=["/executor/exec", "/executor/files"], tool_config={"/executor/files": {"mode": "source"}}),
            "programming": dict(tool_binaries=["/executor/files", "/executor/git"], tool_config={"/executor/files": {"mode": "source"}}),
            "runtime-management": dict(tool_binaries=["/executor/host"], tool_config={}),
            "unspecified": dict(tool_binaries=["/executor/files"], tool_config={}),
            "conflicting": dict(tool_binaries=["/executor/files"], tool_config={"/executor/files": {"mode": "other"}}),
            "explicit-empty": dict(tool_binaries=["/executor/files"], tool_config={"/executor/files": {}}),
        }
        saved = {name: invoke(SETUP, "tool_profile_create", dict(directory=str(tools), name=name, document=definition))["result"]
                 for name, definition in definitions.items()}
        config = dict(setup_endpoint=dict(command=str(SETUP), args=["invoke"]),
                      auth_endpoint=dict(command="/never-auth", args=[]), consolidate_endpoint=endpoint(run))
        def package(names):
            definition = copy.deepcopy(runtime)
            definition["tool_profiles"] = [dict(name=name, expected_revision=saved[name]["revision"]) for name in names]
            return dict(selection=dict(type="standalone"), runtime=dict(type="snapshot", definition=definition), prompt="hello")
        selected = ["base", "programming", "runtime-management"]
        # Inline definitions use the same composer without requiring saved copies.
        inline = package(["base"])
        inline["inline_tool_profiles"] = [dict(name="only-inline", definition=definitions["programming"])]
        result = invoke(SUBMIT, "run", inline, config)
        assert result["config"]["tool_binaries"] == ["/executor/exec", "/executor/files", "/executor/git"]
        assert result["config"]["tool_config"] == {"/executor/files": {"mode": "source"}}
        assert not (tools / "only-inline.json").exists()
        assert "inline_tool_profiles" not in result["config"]
        # Equal contents do not excuse selecting one identity via both forms.
        duplicate = package(["base"])
        duplicate["inline_tool_profiles"] = [dict(name="base", definition=definitions["base"])]
        unavailable_setup = dict(config, setup_endpoint=dict(command="/must-not-load", args=[]))
        error = invoke(SUBMIT, "run", duplicate, unavailable_setup, "conflict")
        assert error["facts"]["reason"] == "duplicate_tool_profile"
        assert error["facts"]["sources"] == ["runtime.tool_profiles[0]", "input.inline_tool_profiles[0]"]
        assert "selected more than once" in error["message"]
        # Entirely inline selections need no tool-directory access at all.
        standalone_inline = package([])
        standalone_inline["inline_tool_profiles"] = inline["inline_tool_profiles"]
        assert invoke(SUBMIT, "run", standalone_inline, unavailable_setup)["config"]["tool_binaries"] == ["/executor/files", "/executor/git"]
        prepared = invoke(SUBMIT, "run", package(selected), config)
        assert prepared["config"]["tool_binaries"] == ["/executor/exec", "/executor/files", "/executor/git", "/executor/host"]
        assert prepared["config"]["tool_config"] == {"/executor/files": {"mode": "source"}}
        assert "profiles" not in prepared["config"] and "tools" not in prepared["config"]
        # Omitted configuration is compatible in either selection order.
        for names in (["base", "unspecified"], ["unspecified", "base"]):
            result = invoke(SUBMIT, "run", package(names), config)
            assert result["config"]["tool_config"] == {"/executor/files": {"mode": "source"}}
        for name in ("conflicting", "explicit-empty"):
            for names in (["base", name], [name, "base"]):
                error = invoke(SUBMIT, "run", package(names), config, "conflict")
                assert error["facts"]["profiles"] == names
                assert error["facts"]["tool"] == "/executor/files"
                assert "mode" not in error["facts"]  # no configuration payload leakage
        stale = package(selected)
        stale["runtime"]["definition"]["tool_profiles"][1]["expected_revision"] = "0" * 64
        invoke(SUBMIT, "run", stale, config, "conflict")
        missing = package(selected)
        missing["runtime"]["definition"]["tool_profiles"][1]["name"] = "missing"
        invoke(SUBMIT, "run", missing, config, "input_read_failed")
        # A replacement affects subsequent preparation, not the prior snapshot.
        changed = dict(tool_binaries=["/executor/new-git"], tool_config={})
        invoke(SETUP, "tool_profile_replace", dict(directory=str(tools), name="programming", document=changed, expected_revision=saved["programming"]["revision"]))
        fresh = package(selected)
        fresh["runtime"]["definition"]["tool_profiles"][1]["expected_revision"] = None
        assert invoke(SUBMIT, "run", fresh, config)["config"]["tool_binaries"] == ["/executor/exec", "/executor/files", "/executor/new-git", "/executor/host"]
        assert "/executor/git" in prepared["config"]["tool_binaries"]
        # Consolidation receives the same composed execution shape; no new routing path.
        consolidation = copy.deepcopy(fresh)
        consolidation["selection"] = dict(type="goal", endpoint=endpoint(goal), config={}, goal=dict(id="goal-development"))
        consolidation["prompt"] = ""
        consolidation["runtime"]["definition"]["context"] = json.loads((ROOT / "../tests/components/setup/fixtures/runtime.json").read_text())["context"]
        result = invoke(SUBMIT, "consolidate", consolidation, config)
        assert result["config"]["execution"]["tool_binaries"] == ["/executor/exec", "/executor/files", "/executor/new-git", "/executor/host"]
        stored = invoke(SETUP, "profile_get", dict(directory=str(profiles), name="shared"))["result"]["document"]
        stored.pop("metadata")
        assert stored == original
        print("PASS: runtime and inline selections, composed profiles, duplicate identities, conflicts, revisions, snapshots and consolidation through real Setup/Submit")


if __name__ == "__main__":
    main()
