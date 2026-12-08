#!/usr/bin/python3
"""Read-only Setup fixture: no State configured, and no runtime is invoked."""
import json, sys, pathlib
r = json.loads(sys.stdin.readline())
assert r['operation'] == 'profile_get'
assert r['input'].get('account') in (None, 'fixture')
ep = {'command': '/unused/executable', 'args': ['invoke']}
runtime = {
    'auth_endpoint': ep, 'account': 'fixture', 'run_endpoint': ep,
    'launch_cwd': None, 'context': None,
    'execution': {
        'settings': {'model': 'fixture', 'instructions': '', 'reasoning_effort': 'low',
                     'reasoning_summary': 'none', 'reasoning_context': 'current_turn'},
        'turn_endpoint': ep, 'execute_endpoint': ep,
        'max_turns': 1, 'max_tool_calls': 1,
        'request_timeout_seconds': 30, 'tool_timeout_seconds': 30,
    },
}
context_file = pathlib.Path(__file__).with_name('context-fixture.json')
if context_file.exists():
    runtime['context'] = json.loads(context_file.read_text())
print(json.dumps({'protocol': 'mrc-component', 'version': 1, 'trace_id': r['trace_id'], 'request_id': r['request_id'],
                  'result': {'name': r['input']['name'], 'revision': 'a' * 64,
                             'writable': True, 'document': {}, 'runtime': runtime,
                             'metadata': {'description': ''}}}))
