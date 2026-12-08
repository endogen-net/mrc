#!/usr/bin/env python3
"""CLI command routing through real Host/Broker; synthetic Goal and Submit only."""
import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time

FIXTURE = r'''#!/usr/bin/python3
import json, sys, os, socket, time
from pathlib import Path
r = json.loads(sys.stdin.readline())
if Path(sys.argv[0]).name == 'mrc-goal':
    result = {'goal': {'id': 'g1', 'revision': 0, 'name': 'test', 'instructions': 'test goal', 'locations': [], 'scope_id': 'scope', 'runtime_ref': 'test'}}
    print(json.dumps(dict(protocol='mrc-component', version=1, trace_id=r['trace_id'], result=result)))
    sys.exit(0)
assert r['operation'] == 'consolidate' and r['input']['prompt'] == '' and not r['input'].get('carry_forward'), r
Path(os.environ['CAPTURE']).write_text(json.dumps(r))
result = {'understanding': {'id': 'u1', 'scope_id': 'scope', 'understanding_type': 'consolidation', 'revision': 1, 'content': 'summary', 'coverage': {'through_ordinal': 1, 'through_interaction_id': 'i1'}, 'created_at': '2026-01-01T00:00:00Z'}, 'run_id': '0123456789abcdef0123456789abcdef', 'sources': {'scope_id': 'scope', 'policies': [], 'consolidation': None, 'history': {'after_ordinal': 0, 'through_ordinal': 1, 'complete': True, 'interactions': [{'id': 'i1', 'ordinal': 1, 'settled': True, 'outcome': 'completed'}]}}, 'budget': {'unit': 'serialized_utf8_bytes', 'limit': 1000, 'used': 100, 'source_bytes': 200}}
product = dict(protocol='mrc-component', version=1, trace_id=r['trace_id'], result=result)
for target in r['output_targets']:
    if 'mrc-consolidate' not in target['select']['components'] or 'result' not in target['select']['kinds']:
        continue
    record = dict(protocol='mrc-output', version=2, trace_id=r['trace_id'], timestamp_ms=int(time.time()*1000), target_id=target['id'], component='mrc-consolidate', instance_id='fixture', kind='result', surface='result', values={'': product})
    with socket.socket(socket.AF_UNIX) as sock:
        sock.connect(target['socket_path'])
        sock.sendall((json.dumps(record)+'\n').encode())
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['cli', 'host', 'broker']:
        parser.add_argument('--'+name, required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='mrc-cli-consolidate-') as directory:
        root = Path(directory)
        binaries = root / 'bin'
        binaries.mkdir()
        for name in ['mrc-goal', 'mrc-submit', 'mrc-setup', 'mrc-auth', 'mrc-consolidate']:
            path = binaries / name
            path.write_text(FIXTURE)
            path.chmod(0o700)
        env = dict(os.environ, PATH=f'{binaries}:/usr/bin:/bin', CAPTURE=str(root/'request.json'))
        processes = []
        try:
            for command, socket in [
                ([str(args.broker.resolve()), '--directory', str(root/'broker')], root/'broker/control.sock'),
                ([str(args.host.resolve()), '--socket', str(root/'host.sock'), '--registrations', str(root/'registrations.json')], root/'host.sock'),
            ]:
                process = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
                processes.append(process)
                deadline = time.monotonic()+5
                while not socket.exists():
                    assert process.poll() is None, (command, process.stderr.read())
                    assert time.monotonic() < deadline, command
                    time.sleep(.02)
            cli = subprocess.Popen([str(args.cli.resolve()), '--host', str(root/'host.sock'), '--broker', str(root/'broker/control.sock'), '--runtime-directory', str(root), 'start', 'test'], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            processes.append(cli)
            cli.stdin.write(b'/consolidate\n')
            cli.stdin.flush()
            output = b''
            deadline = time.monotonic()+10
            while b'Consolidation published:' not in output:
                assert time.monotonic() < deadline, (output, cli.poll())
                if select.select([cli.stdout], [], [], .1)[0]:
                    chunk = os.read(cli.stdout.fileno(), 65536)
                    assert chunk, (output, cli.stderr.read())
                    output += chunk
            cli.stdin.write(b'/quit\n')
            cli.stdin.flush()
            remaining, errors = cli.communicate(timeout=5)
            output += remaining
            assert cli.returncode == 0 and not errors, (output, errors)
            assert b'user: /consolidate' not in output
            request = json.loads((root/'request.json').read_text())
            assert request['result_delivery'] == 'targets'
            assert any(t['id'] == 'cli.consolidations' for t in request['output_targets'])
            print('PASS: CLI /consolidate -> Host admission -> synthetic Submit -> Broker -> validated publication display; no ordinary prompt.')
        finally:
            for process in reversed(processes):
                if process.poll() is None:
                    process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == '__main__':
    main()
