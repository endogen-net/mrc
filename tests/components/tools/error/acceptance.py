#!/usr/bin/env python3
"""Private real Gate → Error acceptance. Build tools/error, error, runtime-gate,
and execute in debug first. No deployed configuration or provider is used.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import uuid


def run(root):
    tool = root/'tools/error/target/debug/mrc-tool-error'
    error = root/'error/target/debug/mrc-error'
    gate = root/'runtime-gate/target/debug/mrc-runtime-gate'
    adapter = root/'execute/target/debug/mrc-runtime-invoke'
    uid = lambda: str(uuid.uuid4())
    encode = lambda v: (json.dumps(v, ensure_ascii=False)+'\n').encode()
    with tempfile.TemporaryDirectory(prefix='mrc-error-tools-') as tmp:
        d = Path(tmp)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(('MRC_ERROR_', 'MRC_EMERGENCY_'))}
        env.update(HOME=tmp, XDG_STATE_HOME=str(d/'state'), XDG_DATA_HOME=str(d/'data'))
        archive, gs = d/'archive.sock', d/'gate.sock'
        trace = uid()

        def rpc(op, data):
            rid = uid()
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
                s.settimeout(10)
                s.connect(str(archive))
                s.sendall(encode(dict(protocol='mrc-error-store', version=1,
                                     request_id=rid, operation=op, input=data)))
                reply = json.loads(s.makefile('rb').readline())
                assert reply['request_id'] == rid and reply['status'] == 'ok', reply
                return reply['result']

        def invoke(op, data, config, ok=True):
            rid = uid()
            req = dict(protocol='mrc-component', version=1, trace_id=trace,
                       request_id=rid, operation=op, input=data, config=config)
            p = subprocess.run([str(tool), 'invoke'], input=encode(req),
                               capture_output=True, timeout=20, env=env)
            assert (p.returncode == 0) == ok, (op, p.returncode, p.stdout, p.stderr)
            assert p.stdout, (op, p.returncode, p.stderr)
            product = json.loads(p.stdout)
            assert product['trace_id'] == trace and product['request_id'] == rid
            return product['result']

        def wait(p, path):
            deadline = time.monotonic()+8
            while not path.exists():
                assert p.poll() is None, 'private service exited'
                assert time.monotonic() < deadline, 'private service startup timed out'
                time.sleep(.01)

        def hashes():
            return {str(p.relative_to(d/'store')): hashlib.sha256(p.read_bytes()).hexdigest()
                    # SQLite read marks in the transient WAL index can change on SELECT.
                    for p in (d/'store').rglob('*') if p.is_file() and not p.name.endswith('-shm')}

        with open(d/'services.log', 'w+b') as log:
            processes = []
            try:
                p = subprocess.Popen([str(error), 'serve', '--socket', str(archive),
                                      '--directory', str(d/'store')], env=env, stdout=log, stderr=log)
                processes.append(p)
                wait(p, archive)
                ids, originals = [], []
                obs = uid()
                payload = (b'\x00\xfforiginal binary ' + '日本語🦀'.encode())*3000
                for n in range(3):
                    report = dict(protocol='mrc-message', version=2, record='report', report_id=uid(),
                                  instance_id=uid(), component='fixture', component_version='1',
                                  timestamp_ms=n, level='error', disposition='observation',
                                  trace_id=trace, code='fixture_failed', message='Original 日本語',
                                  facts_version=1, facts={'original': n})
                    ids.append(report['report_id'])
                    if n == 0:
                        report['attachments'] = [dict(name=name, source='fixture',
                            media_type='application/octet-stream', representation='observed_bytes')
                            for name in ['body', 'limited', 'invalid_end']]
                    originals.append(report)
                frames = [encode(originals[0])]
                for offset in range(0, len(payload), 32768):
                    frames.append(encode(dict(protocol='mrc-message', version=2, record='evidence',
                        report_id=ids[0], name='body', offset=offset,
                        data_base64=base64.b64encode(payload[offset:offset+32768]).decode())))
                # Validly closed emitted data from an incomplete source, and an
                # invalid digest: both must remain retrievable as original evidence.
                for name in ['limited', 'invalid_end']:
                    frames.append(encode(dict(protocol='mrc-message', version=2, record='evidence',
                        report_id=ids[0], name=name, offset=0, data_base64='AP9h')))
                    frames.append(encode(dict(protocol='mrc-message', version=2, record='evidence_end',
                        report_id=ids[0], name=name, bytes_emitted=3,
                        sha256=hashlib.sha256(b'\x00\xffa').hexdigest() if name == 'limited' else '0'*64,
                        source_complete=False, ended_by='source_limit')))
                # Deliberately incomplete attachment: reads must not invent completion.
                raw = b''.join(frames)+encode(originals[1])+encode(originals[2])+b'invalid report\n'
                descriptor = dict(observer=dict(component='fixture-observer', instance_id=uid()),
                    boundary_kind='mrc_process', expected=dict(component='fixture', trace_id=trace))
                for offset in range(0, len(raw), 32768):
                    data = dict(observation_id=obs, offset=offset,
                                data_base64=base64.b64encode(raw[offset:offset+32768]).decode())
                    if offset == 0:
                        data['descriptor'] = descriptor
                    rpc('append', data)
                rpc('settle', dict(observation_id=obs, observed_bytes=len(raw), eof=True, process={}))
                before = hashes()
                cfg = d/'gate.json'
                cfg.write_text(json.dumps(dict(socket_path=str(gs), targets=dict(error=dict(
                    command=str(error), args=['invoke'], cwd=None)), max_connections=8,
                    max_timeout_seconds=300)))
                p = subprocess.Popen([str(gate), 'serve', '--config', str(cfg)], env=env,
                                     stdout=log, stderr=log)
                processes.append(p)
                wait(p, gs)
                config = dict(runtime_gate=dict(adapter_binary=str(adapter), socket_path=str(gs)),
                              error=dict(socket_path=str(archive)))
                read = lambda op, data: invoke(op, data, config)
                owner_desc = json.loads(subprocess.check_output([str(error), 'describe', '--json'], env=env))
                tool_desc = json.loads(subprocess.check_output([str(tool), 'describe', '--json'], env=env))
                owner_results = owner_desc['contracts'][0]['response']['x-mrc-operation-results']
                tool_results = tool_desc['contracts'][0]['response']['x-mrc-operation-results']
                assert len(owner_results) == 5
                assert all(tool_results['error_'+name] == schema for name, schema in owner_results.items())
                tools = invoke('describe_tools', {}, {})['tools']
                assert {t['name'] for t in tools} == {'error_list', 'error_get',
                    'error_get_observation', 'error_read_raw', 'error_read_evidence'}
                found, after = [], 0
                while True:
                    page = read('error_list', dict(trace_id=trace, after=after, limit=1))
                    if not page['reports']:
                        break
                    found.extend(r['report_id'] for r in page['reports'])
                    assert page['next_after'] > after
                    after = page['next_after']
                assert found == ids
                assert len(read('error_list', dict(report_id=ids[1]))['reports']) == 1
                meta = read('error_get', dict(report_id=ids[0]))
                assert meta['header'] == originals[0]
                attachments = {a['name']: a for a in meta['attachments']}
                assert not attachments['body']['report_complete']
                assert attachments['limited']['report_complete']
                assert not attachments['limited']['end']['source_complete']
                assert not attachments['invalid_end']['valid']
                assert not attachments['invalid_end']['report_complete']
                for name in ['limited', 'invalid_end']:
                    page = read('error_read_evidence', dict(report_id=ids[0], attachment=name, offset=0, length=3))
                    assert base64.b64decode(page['data_base64'], validate=True) == b'\x00\xffa'
                observation = read('error_get_observation', dict(observation_id=obs))
                assert observation['durable_through'] == len(raw) and observation['settlement'] is not None
                assert observation['defects']

                def read_all(op, fields):
                    out = bytearray()
                    while True:
                        page = read(op, dict(fields, offset=len(out), length=7001))
                        data = base64.b64decode(page['data_base64'], validate=True)
                        assert page['next_offset'] == len(out)+len(data)
                        if not data:
                            return bytes(out)
                        out.extend(data)
                assert read_all('error_read_raw', dict(observation_id=obs)) == raw
                assert read_all('error_read_evidence', dict(report_id=ids[0], attachment='body')) == payload
                for op in ['append', 'error_append', 'error_settle', 'serve']:
                    invoke(op, {}, config, ok=False)
                invoke('error_list', dict(socket_path='/injected'), config, ok=False)
                refused = invoke('error_get', dict(report_id=uid()), config, ok=False)
                assert refused['error']['code'] == 'dependency_error'
                assert refused['dependency_code'] == 'error_operation_failed'
                invoke('error_read_raw', dict(observation_id=obs, offset=0, length=0), config, ok=False)
                absent = dict(config, error=dict(socket_path=str(d/'absent.sock')))
                unavailable = invoke('error_list', {}, absent, ok=False)
                assert unavailable['result_complete'] is False
                assert unavailable['error']['code'] == 'dependency_error'
                after_hashes = hashes()
                assert before == after_hashes, ('read tools changed archive files', {k for k in before.keys() | after_hashes.keys() if before.get(k) != after_hashes.get(k)})
                print('PASS: five tools through Gate/Error; pagination, original reports, binary ranges, incomplete evidence, defects, refusals, archive database/WAL/payload unchanged')
            finally:
                for p in reversed(processes):
                    p.terminate()
                    try:
                        p.wait(timeout=8)
                    except subprocess.TimeoutExpired:
                        p.kill()
                        p.wait(timeout=5)


if __name__ == '__main__':
    run(Path(__file__).resolve().parents[4] / 'components')
