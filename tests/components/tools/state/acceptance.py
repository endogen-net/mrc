#!/usr/bin/env python3
"""Private real Gate → State acceptance. Build tools/state, state, runtime-gate,
and execute in debug first. No deployed configuration or provider is used.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid


def run(root):
    tool = root/'tools/state/target/debug/mrc-tool-state'
    state = root/'state/target/debug/mrc-state'
    gate = root/'runtime-gate/target/debug/mrc-runtime-gate'
    adapter = root/'execute/target/debug/mrc-runtime-invoke'
    with tempfile.TemporaryDirectory(prefix='mrc-state-tools-') as tmp:
        d = Path(tmp)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(('MRC_ERROR_', 'MRC_EMERGENCY_'))}
        env.update(HOME=tmp, XDG_STATE_HOME=str(d/'state'), XDG_DATA_HOME=str(d/'data'))
        db, sock = d/'history.sqlite', d/'gate.sock'
        trace = str(uuid.uuid4())

        def invoke(binary, op, data, config, ok=True, request_trace=None):
            request_trace = request_trace or trace
            request_id = str(uuid.uuid4())
            req = dict(protocol='mrc-component', version=1, trace_id=request_trace,
                       request_id=request_id, operation=op, input=data, config=config)
            p = subprocess.run([str(binary), 'invoke'], input=(json.dumps(req)+'\n').encode(),
                               capture_output=True, timeout=20, env=env)
            assert (p.returncode == 0) == ok, (op, p.returncode, p.stdout, p.stderr)
            product = json.loads(p.stdout)
            assert product['trace_id'] == request_trace and product['request_id'] == request_id
            return product['result']

        def direct(op, data, request_trace=None):
            return invoke(state, op, data, dict(database_path=str(db)), request_trace=request_trace)

        direct('database_init', dict(create_only=True))
        ids = []
        for n in range(3):
            r = direct('interaction_record', dict(scope_id='scope', expected_history_head=n,
                actor=dict(kind='user') if n != 1 else dict(kind='model', id='test'),
                input=dict(text=f'Original {n} 日本語 🦀'), execution={}))
            iid = r['interaction']['id']
            ids.append(iid)
            direct('interaction_append', dict(interaction_id=iid, scope_id='scope',
                expected_conversation_count=0, expected_evidence_count=0, conversation=[],
                evidence=[dict(source='turn', data=dict(original=n))],
                completion=dict(outcome='completed', response=dict(text=f'Done {n}'))))
        # One original evidence entry alone exceeds Gate's entire product limit.
        large_trace = str(uuid.uuid4())
        huge = 'E'*(17*1024*1024) + ' 日本語 🦀'
        conversation = [dict(kind='message', role='assistant', content='日本語 🦀'*12000)]
        large = direct('interaction_record', dict(scope_id='large', expected_history_head=0,
                       actor=dict(kind='model', id='test'), input=dict(text='large original 日本語'), execution=dict(model='fixture')), request_trace=large_trace)
        large_id = large['interaction']['id']
        direct('interaction_append', dict(interaction_id=large_id, scope_id='large',
            expected_conversation_count=0, expected_evidence_count=0, conversation=conversation,
            evidence=[dict(source='turn', data=huge)], completion=dict(outcome='completed', response=dict(text='done 🦀'))))
        pending = direct('interaction_record', dict(scope_id=None, expected_history_head=None, input='pending', execution={}), request_trace=large_trace)['interaction']['id']
        before = hashlib.sha256(db.read_bytes()).hexdigest()
        cfg = d/'gate.json'
        cfg.write_text(json.dumps(dict(socket_path=str(sock), targets=dict(state=dict(
            command=str(state), args=['invoke'], cwd=None)), max_connections=8,
            max_timeout_seconds=300)))
        with open(d/'gate.log', 'w+b') as log:
            p = subprocess.Popen([str(gate), 'serve', '--config', str(cfg)], env=env,
                                 stdout=log, stderr=log)
            try:
                deadline = time.monotonic()+8
                while not sock.exists():
                    assert p.poll() is None, (d/'gate.log').read_text()
                    assert time.monotonic() < deadline
                    time.sleep(.01)
                config = dict(runtime_gate=dict(adapter_binary=str(adapter), socket_path=str(sock)),
                              state=dict(database_path=str(db)))

                def read(op, data, ok=True, cfg=config):
                    return invoke(tool, op, data, cfg, ok)

                discovery = invoke(tool, 'describe_tools', {}, {})
                assert {t['name'] for t in discovery['tools']} == {
                    'state_history_index', 'state_history_read', 'state_interaction_get', 'state_trace_read',
                    'state_history_list', 'state_trace_list', 'state_interaction_inspect', 'state_interaction_read', 'state_interaction_calls', 'scope_create'}
                calls = read('state_interaction_calls', dict(interaction_id=large_id, scope_id='large'))
                assert calls['interaction_id'] == large_id and not calls['entries']
                index = read('state_history_index', dict(scope_id='scope', offset=1))
                assert index['count'] == 3 and index['entry']['id'] == ids[1]
                head = index['through_ordinal']
                page = read('state_history_read', dict(scope_id='scope', limit=1, through_ordinal=head))
                found = []
                while True:
                    found.extend(e['id'] for e in page['entries'])
                    assert all('evidence' not in e and 'execution' not in e for e in page['entries'])
                    cursor = page['next_after_ordinal']
                    if cursor is None:
                        break
                    page = read('state_history_read', dict(scope_id='scope', limit=1,
                                through_ordinal=head, after_ordinal=cursor))
                assert found == ids
                model = read('state_history_read', dict(scope_id='scope', actor=dict(kind='model', id='test')))
                assert [e['ordinal'] for e in model['entries']] == [2]
                original = read('state_interaction_get', dict(interaction_id=ids[0], scope_id='scope', include_evidence=True))
                assert original['interaction']['input']['text'] == 'Original 0 日本語 🦀'
                assert original['interaction']['evidence'] == [dict(source='turn', data=dict(original=0))]
                found, cursor = [], None
                while True:
                    page = read('state_trace_read', dict(trace_id=trace, after_id=cursor, limit=1))
                    found.extend(e['id'] for e in page['entries'])
                    cursor = page['next_after_id']
                    if cursor is None:
                        break
                assert found == sorted(ids)
                assert read('state_trace_read', dict(trace_id=str(uuid.uuid4())))['entries'] == []
                assert read('state_history_index', dict(scope_id='missing'))['count'] == 0
                for op, data in [('state_interaction_get', dict(interaction_id=ids[0], scope_id='wrong')),
                                 ('state_history_read', dict(scope_id='scope', database_path='/injected')),
                                 ('state_history_read', dict(scope_id='scope', limit=101)),
                                 ('interaction_record', {})]:
                    assert read(op, data, ok=False)['result_complete'] is False
                missing = d/'missing.sqlite'
                bad = dict(config, state=dict(database_path=str(missing)))
                assert read('state_history_read', dict(scope_id='scope'), ok=False, cfg=bad)['result_complete'] is False
                assert not missing.exists()
                # Metadata pages never transfer the large content/evidence.
                summaries, cursor = [], None
                while True:
                    page = read('state_trace_list', dict(trace_id=large_trace, after_id=cursor, limit=1))
                    summaries.extend(page['entries'])
                    assert len(json.dumps(page)) < 4096
                    cursor = page['next_after_id']
                    if cursor is None: break
                assert [e['id'] for e in summaries] == sorted([large_id, pending])
                assert all(e['trace_id'] == large_trace for e in summaries)
                assert [e['id'] for e in read('state_trace_list', dict(trace_id=trace))['entries']] == sorted(ids)
                listed = read('state_history_list', dict(scope_id='scope', limit=1))
                head = listed['through_ordinal']
                assert listed['entries'][0]['id'] == ids[0] and listed['next_after_ordinal'] == 1
                listed = read('state_history_list', dict(scope_id='scope', after_ordinal=1, through_ordinal=head, limit=1))
                assert listed['entries'][0]['id'] == ids[1] and listed['next_after_ordinal'] == 2
                listed = read('state_history_list', dict(scope_id='scope', actor=dict(kind='model', id='test')))
                assert [e['ordinal'] for e in listed['entries']] == [2]
                assert read('state_trace_list', dict(trace_id=str(uuid.uuid4())))['entries'] == []
                assert read('state_history_list', dict(scope_id='missing'))['entries'] == []
                meta = read('state_interaction_inspect', dict(interaction_id=large_id, scope_id='large'))['interaction']
                listed = read('state_history_list', dict(scope_id='large'))['entries'][0]
                assert meta == listed and len(json.dumps(meta)) < 4096
                expected = dict(input=dict(text='large original 日本語'), execution=dict(model='fixture'),
                    conversation=conversation, evidence=[dict(source='turn', data=huge)], response=dict(text='done 🦀'), legacy=None)
                for field in meta['fields']:
                    offset, data = 0, bytearray()
                    while True:
                        chunk = read('state_interaction_read', dict(interaction_id=large_id, scope_id='large',
                            field=field['field'], expected_version=meta['version'], offset=offset, max_bytes=65536))
                        decoded = base64.b64decode(chunk['data_base64'], validate=True)
                        assert len(decoded) <= 65536 and chunk['offset'] == offset
                        assert chunk['next_offset'] == offset+len(decoded) and chunk['total_bytes'] == field['total_bytes']
                        data.extend(decoded)
                        offset = chunk['next_offset']
                        if chunk['eof']: break
                    assert len(data) == field['total_bytes'] and json.loads(data) == expected[field['field']]
                    assert data == json.dumps(expected[field['field']], ensure_ascii=False, sort_keys=True, separators=(',', ':')).encode()
                    eof = read('state_interaction_read', dict(interaction_id=large_id, field=field['field'],
                        expected_version=meta['version'], offset=offset))
                    assert eof['eof'] and eof['data_base64'] == ''
                encoded = json.dumps(expected['input'], ensure_ascii=False, sort_keys=True, separators=(',', ':')).encode()
                inside = encoded.index('日'.encode())+1
                split = read('state_interaction_read', dict(interaction_id=large_id, field='input', expected_version=meta['version'], offset=inside, max_bytes=1))
                assert base64.b64decode(split['data_base64']) == encoded[inside:inside+1]
                # Wrong identity, field, range, version and injected paths reject explicitly.
                for op, data in [
                    ('state_interaction_inspect', dict(interaction_id=large_id, scope_id='wrong')),
                    ('state_interaction_inspect', dict(interaction_id='missing')),
                    ('state_history_list', dict(scope_id='scope', limit=101)),
                    ('state_trace_list', dict(trace_id=trace, database_path='/injected')),
                    ('state_interaction_read', dict(interaction_id=large_id, field='input', expected_version='0'*64)),
                    ('state_interaction_read', dict(interaction_id=large_id, field='input', expected_version=meta['version'], max_bytes=65537)),
                    ('state_interaction_read', dict(interaction_id=large_id, field='input', expected_version=meta['version'], offset=999999)),
                ]:
                    assert read(op, data, ok=False)['result_complete'] is False
                assert hashlib.sha256(db.read_bytes()).hexdigest() == before
                # Public append and settlement invalidate pending-read versions.
                old = read('state_interaction_inspect', dict(interaction_id=pending))['interaction']
                direct('interaction_append', dict(interaction_id=pending, scope_id=None, expected_conversation_count=0,
                    expected_evidence_count=0, conversation=[dict(kind='message', role='user', content='new 🦀')], evidence=[]))
                assert read('state_interaction_read', dict(interaction_id=pending, field='conversation', expected_version=old['version']), ok=False)['error']['code'] == 'conflict'
                current = read('state_interaction_inspect', dict(interaction_id=pending))['interaction']
                assert current['version'] != old['version']
                direct('interaction_append', dict(interaction_id=pending, scope_id=None, expected_conversation_count=1,
                    expected_evidence_count=0, conversation=[], evidence=[], completion=dict(outcome='completed', response=None)))
                assert read('state_interaction_read', dict(interaction_id=pending, field='input', expected_version=current['version']), ok=False)['error']['code'] == 'conflict'
                before = hashlib.sha256(db.read_bytes()).hexdigest()
                assert read('state_interaction_inspect', dict(interaction_id=pending))['interaction']['lifecycle'] == 'settled'
                assert hashlib.sha256(db.read_bytes()).hexdigest() == before
                print('PASS: bounded metadata discovery, all JSON fields reconstructed including 17 MiB evidence, exact cursor/EOF, actor/scope/trace checks, stale-version rejection after append and settlement; reads leave database bytes unchanged')
                print('PASS: real Gate/State discovery, pinned pagination, actor filter, original Unicode content, evidence, trace pages, missing records/storage, mutation/path rejection, database unchanged')
            finally:
                if p.poll() is None:
                    p.terminate()
                    try:
                        p.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        p.kill()
                        p.wait(timeout=5)


if __name__ == '__main__':
    run(Path(__file__).resolve().parents[4] / 'components')
