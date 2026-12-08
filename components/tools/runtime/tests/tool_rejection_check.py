#!/usr/bin/env python3
"""Focused cross-adapter boundary checks; explicit rebuilt binary directory.

No provider, production endpoint, or production Error archive is used. The final
case uses a synthetic Turn and real Run/Execute/Runtime/Files processes.
"""
import argparse
import copy
import json
import os
from pathlib import Path
import socketserver
import subprocess
import tempfile
import threading

TRACE = '12345678-1234-4234-8234-123456789abc'
OPERATIONS = {
    'runtime': 'runtime_consolidate_goal', 'queue': 'queue_add',
    'understanding': 'understanding_publish', 'broker': 'endpoint_read',
    'files': 'write', 'code': 'code_outline', 'git': 'git_diff',
    'exec': 'exec', 'goal': 'goal_create', 'state': 'state_history',
    'error': 'error_list',
}


def envelope(operation, config=None, input=None):
    return dict(protocol='mrc-component', version=1, trace_id=TRACE,
                request_id='rejected-call', operation=operation,
                input={} if input is None else input,
                config={'unexpected': True} if config is None else config)


def invoke(binary, request, env):
    data = request if isinstance(request, bytes) else (json.dumps(request)+'\n').encode()
    return subprocess.run([str(binary), 'invoke'], input=data,
                          capture_output=True, env=env, timeout=30)


def terminal(out):
    reports = [json.loads(line) for line in out.stderr.splitlines()]
    return next(r for r in reversed(reports)
                if r.get('record') == 'report' and r.get('disposition') == 'terminal')


def assert_product(product):
    assert product['protocol'] == 'mrc-component' and product['version'] == 1
    assert product['trace_id'] == TRACE and product['request_id'] == 'rejected-call'
    result = product['result']
    assert result['error']['code'] == 'invalid_request', product
    assert result.get('result_complete') is False or result.get('is_error') is True, product
    assert 'uncertain' not in json.dumps(result), product


def assert_rejected(out):
    assert out.returncode == 2, (out.returncode, out.stdout, out.stderr)
    report = terminal(out)
    assert report['outcome'] == 'rejected' and 'settlement' not in report, report
    assert report['trace_id'] == TRACE and report['request_id'] == 'rejected-call', report


class Receiver(socketserver.ThreadingUnixStreamServer):
    daemon_threads = False

    def __init__(self, path):
        self.records = []
        records = self.records

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                for line in self.rfile:
                    records.append(json.loads(line))
        super().__init__(str(path), Handler)


def adapter_checks(binary, operation, env, directory):
    req = envelope(operation)
    out = invoke(binary, req, env)
    assert_rejected(out)
    assert_product(json.loads(out.stdout))

    # An invalid common envelope never establishes trusted IDs or output routes.
    for field, value in [('version', 2), ('trace_id', 'invalid'),
                         ('request_id', ''), ('unexpected', True)]:
        bad = copy.deepcopy(req)
        bad[field] = value
        out = invoke(binary, bad, env)
        assert out.returncode == 2 and not out.stdout, (binary, out)
        report = terminal(out)
        assert 'trace_id' not in report and 'request_id' not in report, report
    duplicate = json.dumps(req).replace('"input": {}', '"input": {}, "input": {}')+'\n'
    out = invoke(binary, duplicate.encode(), env)
    assert out.returncode == 2 and not out.stdout, (binary, out)

    # The failure product must honor selected Output delivery, not leak to stdout.
    socket_path = directory/'output.sock'
    with Receiver(socket_path) as receiver:
        worker = threading.Thread(target=receiver.serve_forever, daemon=True)
        worker.start()
        try:
            req['result_delivery'] = 'targets'
            req['output_targets'] = [dict(id='test', socket_path=str(socket_path),
                select=dict(kinds=['result', 'diagnostic'], components=[]))]
            out = invoke(binary, req, env)
        finally:
            receiver.shutdown()
            worker.join()
    socket_path.unlink()
    assert_rejected(out)
    assert not out.stdout
    products = [r for r in receiver.records if r.get('kind') == 'result']
    assert len(products) == 1, receiver.records
    # Output projects source data under RFC 6901 field pointers.
    assert_product(products[0]['values'][''])
    print(f'PASS {binary.name}: rejection, malformed envelopes, selected Output')


def runtime_config(directory, client=False):
    endpoint = dict(command='/bin/false', args=['invoke'])
    runtime = dict(host_socket_path=str(directory/'host.sock'),
        broker_socket_path=str(directory/'broker.sock'), submit_endpoint=endpoint,
        submission=dict(setup_endpoint=endpoint, auth_endpoint=endpoint,
                        consolidate_endpoint=endpoint),
        runtime_directory=str(directory/'profiles'),
        actor_id='synthetic-model')
    if client:
        return runtime
    return dict(runtime=runtime, runtime_gate=dict(adapter_binary='/bin/false',
                socket_path=str(directory/'gate.sock')))


TURN = """import json,sys
r=json.load(sys.stdin)
results=[e for e in r['input']['context'] if e['type']=='tool_result']
if not results:
 calls=[dict(id='rejected-call',name='runtime_consolidate_goal',arguments=dict(goal=dict(name='/test')))]
 text=''
elif len(results)==1:
 value=results[0]['output']['output']
 assert value['result_complete'] is False and value['error']['code']=='invalid_request', value
 assert 'Goal endpoint' in value['error']['message'], value
 calls=[dict(id='next-call',name='list_dir',arguments=dict(path='.'))]
 text=''
else:
 assert len(results)==2 and results[1]['id']=='next-call'
 assert any(e['relative_path']=='witness' for e in results[1]['output']['output']['entries'])
 calls=[];text='Continued after known tool rejection.'
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],
 result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation={'opaque':'fixture'})))))
"""


def run_check(binaries, env, directory):
    tool = binaries/'mrc-tool-runtime'
    files = binaries/'mrc-tool-files'
    turn = directory/'turn.py'
    turn.write_text(TURN)
    (directory/'witness').write_text('source')
    # Valid trusted config, specifically missing only the optional Goal binding.
    config = runtime_config(directory)
    out = invoke(tool, envelope('runtime_consolidate_goal', config,
                 dict(goal=dict(name='/test'))), env)
    assert_rejected(out)
    assert_product(json.loads(out.stdout))
    assert 'Goal endpoint' in json.loads(out.stdout)['result']['error']['message']
    request = envelope('run', dict(
        include_evidence=True,
        credentials=dict(type='snapshot', access_token='synthetic-secret', expires_at=9999999999),
        settings=dict(model='fixture', instructions='', reasoning_effort='none',
                      reasoning_summary='none', reasoning_context='current_turn'),
        turn_endpoint=dict(command='python3', args=[str(turn)]),
        execute_endpoint=dict(command=str(binaries/'mrc-execute'), args=['invoke']),
        tool_binaries=[str(tool), str(files)],
        runtime=dict(gate_sockets=dict(runtime=str(directory/'gate.sock'))),
        tool_config={str(tool): dict(runtime=config['runtime']), str(files): dict(cwd=str(directory))},
        max_turns=3), dict(history=[], items=[dict(type='message',
            message=dict(role='user', content='Exercise known rejection.'))]))
    out = invoke(binaries/'mrc-run', request, env)
    assert out.returncode == 0, (out.stdout, out.stderr)
    result = json.loads(out.stdout)['result']
    assert result['result_complete'] is True and result['turns'] == 3, result
    assert result['tool_calls_completed'] == 2, result
    print('PASS real Run/Execute/Runtime/Files: rejected tool result reaches Turn; next tool executes; Run completes')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', type=Path, required=True)
    args = parser.parse_args()
    binaries = args.bin_dir.resolve()
    with tempfile.TemporaryDirectory(prefix='mrc-tool-rejections-') as tmp:
        directory = Path(tmp)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(('MRC_ERROR_', 'MRC_EMERGENCY_'))}
        env.update(HOME=tmp, XDG_CONFIG_HOME=str(directory/'config'),
                   XDG_STATE_HOME=str(directory/'state'), XDG_DATA_HOME=str(directory/'data'))
        for family, operation in OPERATIONS.items():
            adapter_checks(binaries/f'mrc-tool-{family}', operation, env, directory)
        for family in ['runtime', 'broker']:
            adapter_checks(binaries/f'mrc-{family}-client', OPERATIONS[family], env, directory)
        run_check(binaries, env, directory)


if __name__ == '__main__':
    main()
