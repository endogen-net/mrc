"""Optional public Turn interoperability check; not a Host/Execute/State test.

The harness supplies a tool-result fixture. The simulator does not execute tools.
Only explicit binaries are used; no production profile, account or database reads.
"""
import argparse
import json
from pathlib import Path
import selectors
import subprocess
import tempfile
import uuid


def invoke_turn(binary, request, directory, ordinal):
    result = subprocess.run(
        [binary, "invoke"], input=json.dumps(request) + "\n", text=True,
        capture_output=True, timeout=15, check=False,
    )
    (directory / f"turn-{ordinal}.stdout").write_text(result.stdout)
    (directory / f"turn-{ordinal}.stderr").write_text(result.stderr)
    if result.returncode != 0:
        raise AssertionError(f"Turn exited {result.returncode}; see {directory}")
    product = json.loads(result.stdout)
    assert product["trace_id"] == request["trace_id"], product
    assert product["result"]["result_complete"] is True, product
    return product["result"]["turn"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--simulator-bin", required=True)
    parser.add_argument("--turn-bin", required=True)
    args = parser.parse_args()
    directory = Path(tempfile.mkdtemp(prefix="mrc-simulator-turn-"))
    print(f"Evidence: {directory}", flush=True)
    scenario = Path(__file__).resolve().parent.parent / "scenarios/tool-round-trip.json"
    with (directory / "simulator.stderr").open("w") as stderr:
        simulator = subprocess.Popen([
            args.simulator_bin, "serve", "--scenario", str(scenario),
            "--evidence", str(directory / "simulator.jsonl"), "--capture-requests",
            "--exchange-timeout-seconds", "15",
        ], stdout=subprocess.PIPE, stderr=stderr, text=True)
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(simulator.stdout, selectors.EVENT_READ)
                assert selector.select(timeout=5), "no simulator readiness record"
            ready_line = simulator.stdout.readline()
            ready = json.loads(ready_line)
            assert ready["event"] == "listening", ready
            request = {
                "protocol": "mrc-component", "version": 1, "trace_id": str(uuid.uuid4()),
                "operation": "turn", "input": {
                    "context": [{"type": "message", "message": {
                        "role": "user", "content": "Request the known value."}}],
                    "tools": [{"name": "known_value", "description": "Return a known value.",
                        "parameters": {"type": "object", "properties": {
                            "key": {"type": "string"}}, "required": ["key"],
                            "additionalProperties": False}}],
                },
                "config": {
                    "response_url": ready["response_url"], "request_timeout_seconds": 10,
                    "credentials": {"access_token": "synthetic-test-only", "expires_at": 9999999999},
                    "settings": {"model": "simulated", "instructions": "",
                        "reasoning_effort": "low", "reasoning_summary": "none",
                        "reasoning_context": "current_turn"},
                },
            }
            first = invoke_turn(args.turn_bin, request, directory, 1)
            assert first["calls"] == [{"id": "call_known_37", "name": "known_value",
                "arguments": {"key": "answer"}}], first
            request["input"]["context"].extend([
                {"type": "continuation", "continuation": first["continuation"]},
                {"type": "tool_result", "id": first["calls"][0]["id"],
                    "output": {"value": 37}},
            ])
            second = invoke_turn(args.turn_bin, request, directory, 2)
            assert second["calls"] == [], second
            assert second["text"] == "The tool returned the expected value.", second
            remaining, _ = simulator.communicate(timeout=5)
            (directory / "simulator.stdout").write_text(ready_line + remaining)
            assert simulator.returncode == 0, simulator.returncode
            events = [json.loads(line) for line in (directory / "simulator.jsonl").read_text().splitlines()]
            assert events[-1]["details"]["outcome"] == "finished"
            assert events[-1]["details"]["completed_exchanges"] == 2
            print("PASS: ordinary Turn HTTP/SSE calls, continuation and supplied tool-result fixture")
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
