#!/usr/bin/python3
"""State protocol fixture; tests control a single pending/settled interaction."""
import json, sys, pathlib
r = json.loads(sys.stdin.readline())
i = r['input']
assert i['scope_id'] == 'goal-scope'
database = pathlib.Path(r['config']['database_path'])
entry = json.loads(database.read_text())
with database.with_suffix('.calls').open('a') as log:
    log.write(r['operation'] + '\n')
ordinal = entry['ordinal']
if r['operation'] == 'history_index':
    result = {'scope_id': i['scope_id'], 'after_ordinal': 0, 'through_ordinal': ordinal,
              'count': ordinal, 'entry': None}
elif r['operation'] == 'history_read':
    assert i['after_ordinal'] == ordinal - 1 and i['through_ordinal'] == ordinal
    assert i['limit'] == 1 and i['include_evidence'] is False
    result = {'scope_id': i['scope_id'], 'entries': [entry], 'through_ordinal': ordinal,
              'next_after_ordinal': None}
else:
    raise AssertionError(r['operation'])
print(json.dumps({'protocol': 'mrc-component', 'version': 1, 'trace_id': r['trace_id'],
                  'request_id': r['request_id'], 'result': result}))
