#!/usr/bin/env python3
"""Explicit live Auth -> Run -> Turn streaming check; no recording or tools.

Uses saved credentials through Auth's public protocol, never printing credentials,
provider evidence, or retained products. Auth may renew its saved credentials.
"""
import argparse
import json
import pathlib
import subprocess
import sys
import threading
import time
import uuid

parser = argparse.ArgumentParser(description=__doc__)
for name in ('auth', 'run', 'turn'):
    parser.add_argument('--'+name, required=True, type=pathlib.Path)
parser.add_argument('--account', required=True)
parser.add_argument('--model', required=True)
args = parser.parse_args()
trace = str(uuid.uuid4())
base = dict(protocol='mrc-component', version=1, trace_id=trace)
auth_request = dict(base, operation='credentials', input=dict(account_id=args.account), config={})
result = subprocess.run([str(args.auth.resolve()), 'invoke'], input=(json.dumps(auth_request)+'\n').encode(),
                        capture_output=True, timeout=90)
if result.returncode != 0:
    print('Live check blocked: Auth did not deliver credentials (exit %s).' % result.returncode)
    sys.exit(1)
product = json.loads(result.stdout)
assert product['trace_id'] == trace
credentials = {key: product['result'][key] for key in ('access_token', 'expires_at')}
credentials['type'] = 'snapshot'
request = dict(base, operation='run', input=dict(history=[], items=[dict(type='message', message=dict(role='user',
    content='Compute the sum of the squares of the integers from 1 through 20. Explain the calculation briefly. Do not use tools.'))]),
    config=dict(output_mode='stream', credentials=credentials,
                settings=dict(model=args.model, instructions='You are a helpful assistant.', reasoning_effort='low',
                              reasoning_summary='detailed', reasoning_context='current_turn'),
                turn_endpoint=dict(command=str(args.turn.resolve()), args=['invoke']),
                execute_endpoint=dict(command='/unused-execute', args=[]), max_turns=1, request_timeout_seconds=120))
started = time.monotonic()
child = subprocess.Popen([str(args.run.resolve()), 'invoke'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
errors = bytearray()
def drain():
    for chunk in iter(lambda: child.stderr.read(8192), b''):
        errors.extend(chunk)
reader = threading.Thread(target=drain)
reader.start()
counts = dict(answer=0, reasoning_summary=0)
texts = dict(answer='', reasoning_summary='')
sequence = 0
first = None
terminal = None
try:
    child.stdin.write((json.dumps(request)+'\n').encode()); child.stdin.close()
    # Prevent a broken executable from leaving a live test hanging indefinitely.
    deadline = threading.Timer(150, child.kill); deadline.start()
    for line in child.stdout:
        assert terminal is None, 'Output after terminal product'
        frame = json.loads(line)
        assert frame['trace_id'] == trace
        data = frame['result']
        if data.get('type') == 'text_delta':
            assert data['sequence'] == sequence+1
            sequence = data['sequence']
            if first is None: first = time.monotonic()-started
            channel = data['delta']['channel']
            counts[channel] += 1; texts[channel] += data['delta']['text']
        else:
            terminal = data
    exit_code = child.wait(timeout=5)
    reader.join(timeout=5)
    if exit_code != 0:
        codes = [json.loads(line).get('code') for line in errors.splitlines()]
        print('Live Run failed: exit=%s, codes=%s, updates=%s' % (exit_code, codes, counts))
        sys.exit(1)
    assert terminal and terminal['result_complete'], 'No completed terminal product'
    assert counts['answer'] > 0, 'No incremental answer updates'
    assert ''.join(terminal['texts']).strip(), 'Empty final answer'
    # Run history includes canonical provider continuations for the active Run.
    # Later conversational projection is verified separately through the TUI.
    if texts['reasoning_summary']:
        assert texts['reasoning_summary'] not in ''.join(terminal['texts'])
    print('Live streaming passed: answer deltas=%s, public summary deltas=%s, first update=%.2fs, total=%.2fs; final completion verified, summary separate from final answer.' %
          (counts['answer'], counts['reasoning_summary'], first, time.monotonic()-started))
    if not counts['reasoning_summary']:
        print('Provider supplied no public reasoning summary; live summary emission remains unverified.')
finally:
    if 'deadline' in locals(): deadline.cancel()
    if child.poll() is None: child.kill(); child.wait()
    reader.join(timeout=5)
