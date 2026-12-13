#!/usr/bin/env python3
"""Private real Gate → Host client → Host steering acceptance (no provider).
Pass --bins containing mrcd, mrc-tool-host, mrc-host-client,
mrc-runtime-gate and mrc-runtime-invoke. Mailbox consumption is a fixture.
"""
import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import uuid


def run(bins):
    with tempfile.TemporaryDirectory(prefix='mrc-steering-') as tmp:
        d = Path(tmp)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(('MRC_ERROR_', 'MRC_EMERGENCY_'))}
        env.update(HOME=tmp, XDG_STATE_HOME=str(d/'state'), XDG_DATA_HOME=str(d/'data'))
        host, gate = d/'host.sock', d/'gate.sock'
        procs, logs = [], []
        caller, target, submission = [str(uuid.uuid4()) for _ in range(3)]

        def launch(args, path):
            log = open(d/f'log-{len(logs)}', 'w+b')
            logs.append(log)
            p = subprocess.Popen(list(map(str, args)), stdout=log, stderr=log, env=env)
            procs.append(p)
            deadline = time.monotonic()+8
            while not path.exists():
                assert p.poll() is None, Path(log.name).read_text()
                assert time.monotonic() < deadline
                time.sleep(.01)

        def rpc(command, trace=target):
            with socket.socket(socket.AF_UNIX) as s:
                s.settimeout(5)
                s.connect(str(host))
                s.sendall((json.dumps(dict(protocol='mrc-host', version=20,
                    request_id=str(uuid.uuid4()), trace_id=trace, command=command))+'\n').encode())
                return json.loads(s.makefile('rb').readline())['reply']

        def tool(operation, input, ok=True):
            req = dict(protocol='mrc-component', version=1, trace_id=caller,
                request_id=str(uuid.uuid4()), operation=operation,
                input=input,
                config=dict(host=dict(host_socket_path=str(host)),
                    runtime_gate=dict(socket_path=str(gate), adapter_binary=str(bins/'mrc-runtime-invoke'))))
            p = subprocess.run([str(bins/'mrc-tool-host'), 'invoke'],
                input=(json.dumps(req)+'\n').encode(), capture_output=True, env=env, timeout=15)
            assert (p.returncode == 0) == ok, (p.returncode, p.stdout, p.stderr)
            return json.loads(p.stdout)['result']

        def steer(text, ok=True, activity=target):
            return tool('activity_steer', dict(invocation_id=activity,
                submission_id=submission, text=text), ok)

        def controls(activity=target, ok=True):
            return tool('activity_controls', dict(invocation_id=activity), ok)

        try:
            launch([bins/'mrcd', '--socket', host, '--queue-database', d/'queue.sqlite'], host)
            cfg = d/'gate.json'
            cfg.write_text(json.dumps(dict(socket_path=str(gate), targets=dict(host=dict(
                command=str(bins/'mrc-host-client'), args=['invoke'], cwd=None)),
                max_connections=8, max_timeout_seconds=300)))
            launch([bins/'mrc-runtime-gate', 'serve', '--config', cfg], gate)
            reply = rpc(dict(operation='submit', goal_id='steering-test', mailbox=True,
                invocation=dict(endpoint=dict(command='/usr/bin/python3', args=['-c',
                    'import sys,time; sys.stdin.readline(); time.sleep(30)']), cwd=tmp,
                    payload=dict(protocol='mrc-component', version=1, trace_id=target,
                        operation='fixture', input={}, config={}))))
            assert reply['type'] == 'submitted', reply
            empty = controls()
            assert empty == dict(type='controls', invocation_id=target, closed=False, pending=[], acknowledged=[])
            missing = str(uuid.uuid4())
            controls(missing, ok=False)
            assert rpc(dict(operation='controls', invocation_id=missing))['code'] == 'not_found'
            text = 'Investigate this finding first. 日本語 🦀'
            expected = dict(type='steering_requested', invocation_id=target, submission_id=submission)
            assert steer(text) == expected
            assert steer(text) == expected  # explicit same-ID submission is deduplicated by Host
            snapshot = controls()
            assert snapshot['pending'] == [dict(submission_id=submission,
                command=dict(type='steering', text='[MRC · model steering] '+text))], snapshot
            assert controls() == snapshot  # reads neither consume nor acknowledge
            steer('different text with same ID', ok=False)
            steer(text, ok=False, activity=str(uuid.uuid4()))
            rpc(dict(operation='ack_controls', invocation_id=target, submission_ids=[submission]))
            snapshot = controls()
            assert not snapshot['pending'] and submission not in snapshot['acknowledged']
            # One-shot callers released observation after acceptance; do not
            # reuse or replay the submission ID after consumption freed it.
            rpc(dict(operation='close_controls', invocation_id=target))
            assert controls()['closed']
            assert submission not in controls()['acknowledged']
            steer('closed mailbox', ok=False)
            rpc(dict(operation='cancel', invocation_id=target))
            deadline = time.monotonic()+5
            while rpc(dict(operation='inspect', invocation_id=target))['activity']['state'] != 'exited':
                assert time.monotonic() < deadline
                time.sleep(.02)
            assert controls()['closed'] and submission not in controls()['acknowledged']
            print('PASS: Gate steering and read-only control snapshots before/after acknowledgement/closure/settlement, exact target/Unicode text, stable IDs, deduplication, acknowledgement, rejection and settlement')
        finally:
            for p in reversed(procs):
                if p.poll() is None:
                    p.terminate()
                    try:
                        p.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        p.kill()
                        p.wait(timeout=5)
            for log in logs:
                log.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bins', required=True, type=Path)
    run(parser.parse_args().bins.resolve())
