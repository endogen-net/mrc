"""Optional local saved-profile -> Submit -> Run -> Turn -> HTTP provider check.

Uses real Setup, Execute and Exec, but a synthetic Auth executable. No Host,
State, VM, production credentials or saved user configuration participates.
Explicit built binaries are required; this script neither builds nor installs.
"""
import argparse
import json
import os
from pathlib import Path
import selectors
import subprocess
import sys
import tempfile
import uuid


def endpoint(binary, *args):
    return {"command": str(binary), "args": list(args) or ["invoke"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", required=True)
    parser.add_argument("--simulator-bin", required=True)
    args = parser.parse_args()
    bins = Path(args.bin_dir).resolve()
    simulator_binary = Path(args.simulator_bin).resolve()
    for binary in [simulator_binary, *[bins / name for name in (
        "mrc-setup", "mrc-submit", "mrc-run", "mrc-turn", "mrc-execute", "mrc-tool-exec")]]:
        if not binary.is_file():
            parser.error(f"missing explicit binary: {binary}")
    directory = Path(tempfile.mkdtemp(prefix="mrc-provider-endpoint-"))
    print(f"Evidence: {directory}", flush=True)
    env = dict(os.environ, HOME=str(directory), XDG_CONFIG_HOME=str(directory / "config"),
               XDG_DATA_HOME=str(directory / "data"), XDG_STATE_HOME=str(directory / "state"),
               XDG_RUNTIME_DIR=str(directory))
    call_id = "call_endpoint_37"
    threshold = 75_000
    compaction = {"check": "equals", "path": "/context_management",
                  "value": [{"type": "compaction", "compact_threshold": threshold}]}
    scenario = {"version": 1, "name": "runtime-provider-endpoint", "exchanges": [
        {"name": "execute", "expect": [
            compaction,
            {"check": "equals", "path": "/model", "value": "simulated"},
            {"check": "equals", "path": "/stream", "value": True},
            {"check": "array_item", "path": "/tools", "matching": {"/name": "mrc"},
             "expect": [{"check": "array_item", "path": "/tools", "matching": {"/name": "exec"},
                         "expect": [{"check": "equals", "path": "/parameters/type", "value": "object"}]}]},
        ], "reply": {"kind": "function_call", "call_id": call_id, "name": "exec", "namespace": "mrc",
                     "arguments": {"command": "printf '37\\n'", "cwd": str(directory),
                                   "max_output_bytes": 1024, "timeout_seconds": 5}}},
        {"name": "check-tool-result", "expect": [
            compaction,
            {"check": "array_item", "path": "/input",
             "matching": {"/type": "function_call", "/call_id": call_id},
             "expect": [{"check": "equals", "path": "/name", "value": "exec"}]},
            {"check": "array_item", "path": "/input",
             "matching": {"/type": "function_call_output", "/call_id": call_id},
             "expect": [{"check": "json_string", "path": "/output", "expect": [
                 {"check": "equals", "path": "/output/exit_code", "value": 0},
                 {"check": "equals", "path": "/output/stdout/excerpt/data", "value": "37\n"}]}]},
        ], "reply": {"kind": "text", "text": "Endpoint tool round trip passed."}},
    ]}
    scenario_path = directory / "scenario.json"
    scenario_path.write_text(json.dumps(scenario))
    auth = directory / "auth.py"
    auth.write_text("""import json,sys
r=json.loads(sys.stdin.readline())
assert r['operation']=='credentials'
assert r['input']['account_id']=='simulator-test'
print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],
 'request_id':r.get('request_id'),'result':{
 'account_id':'simulator-test','access_token':'synthetic-test-only','expires_at':9999999999}}))
""")
    with (directory / "simulator.stderr").open("w") as stderr:
        simulator = subprocess.Popen([
            str(simulator_binary), "serve", "--scenario", str(scenario_path),
            "--evidence", str(directory / "simulator.jsonl"), "--capture-requests",
            "--exchange-timeout-seconds", "20",
        ], stdout=subprocess.PIPE, stderr=stderr, text=True, env=env)
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(simulator.stdout, selectors.EVENT_READ)
                assert selector.select(timeout=5), "no simulator readiness record"
            ready_line = simulator.stdout.readline()
            ready = json.loads(ready_line)
            assert ready["event"] == "listening", ready
            tool_directory = directory / "tool-profiles"
            tool_directory.mkdir()
            (tool_directory / "exec.json").write_text(json.dumps({
                "tool_binaries": [str(bins / "mrc-tool-exec")], "tool_config": {},
            }))
            runtime = {
                "tool_directory": str(tool_directory), "tool_profiles": [{"name": "exec"}],
                "auth_endpoint": endpoint(sys.executable, str(auth)), "account": "simulator-test",
                "run_endpoint": endpoint(bins / "mrc-run"), "launch_cwd": str(directory),
                "execution": {
                    "compact_threshold": threshold,
                    "response_url": ready["response_url"], "workdir": str(directory),
                    "settings": {"model": "simulated", "instructions": "",
                                 "reasoning_effort": "low", "reasoning_summary": "none",
                                 "reasoning_context": "current_turn"},
                    "turn_endpoint": endpoint(bins / "mrc-turn"),
                    "execute_endpoint": endpoint(bins / "mrc-execute"),
                    "max_turns": 3, "max_tool_calls": 2, "request_timeout_seconds": 10,
                    "tool_timeout_seconds": 10, "runtime": {"gate_sockets": {}},
                },
            }
            profiles = directory / "profiles"
            profiles.mkdir()
            (profiles / "test.json").write_text(json.dumps(runtime))
            trace = str(uuid.uuid4())
            request = {"protocol": "mrc-component", "version": 1, "trace_id": trace,
                "operation": "run", "input": {
                    "selection": {"type": "standalone"},
                    "runtime": {"type": "profile", "directory": str(profiles), "name": "test"},
                    "overrides": {"account": "simulator-test"},
                    "prompt": "Execute the known-value command and report the result.",
                }, "config": {
                    "setup_endpoint": endpoint(bins / "mrc-setup"),
                    "auth_endpoint": endpoint(sys.executable, str(auth)),

                }}
            (directory / "submit.request.json").write_text(json.dumps(request))
            result = subprocess.run([str(bins / "mrc-submit"), "invoke"],
                input=json.dumps(request) + "\n", text=True, capture_output=True,
                timeout=30, check=False, env=env)
            (directory / "submit.stdout").write_text(result.stdout)
            (directory / "submit.stderr").write_text(result.stderr)
            assert result.returncode == 0, f"Submit/Run exited {result.returncode}; see {directory}"
            product = json.loads(result.stdout)
            assert product["trace_id"] == trace, product
            assert product["result"]["result_complete"] is True, product
            assert product["result"]["texts"] == ["Endpoint tool round trip passed."], product
            assert product["result"]["turns"] == 2, product
            assert product["result"]["tool_calls_completed"] == 1, product
            remaining, _ = simulator.communicate(timeout=5)
            (directory / "simulator.stdout").write_text(ready_line + remaining)
            assert simulator.returncode == 0, simulator.returncode
            events = [json.loads(line) for line in (directory / "simulator.jsonl").read_text().splitlines()]
            assert events[-1]["details"]["outcome"] == "finished", events[-1]
            assert events[-1]["details"]["completed_exchanges"] == 2, events[-1]
            print("PASS: saved profile -> Setup/Submit -> Run/Turn -> HTTP/SSE, real Execute/Exec round trip")
        finally:
            if simulator.poll() is None:
                simulator.terminate()
                try:
                    simulator.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    simulator.kill()
                    simulator.communicate(timeout=5)


if __name__ == "__main__":
    main()
