#!/usr/bin/env python3
"""Focused native Host -> Flow -> Submit -> Run -> Mailbox regression.

Uses a private Host/store and real composition binaries. Only Auth and Turn are
fixtures; no provider, credentials, installed services, or acceptance evaluator.
Pass --bin-dir pointing at freshly built matching binaries. Evidence is retained.
"""
import argparse
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[3] / 'components'


def fresh():
    return str(uuid.uuid4())


def wait_for(observe, description):
    end = time.monotonic() + 25
    while time.monotonic() < end:
        value = observe()
        if value:
            return value
        time.sleep(0.04)
    raise AssertionError('timed out observing ' + description)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-dir', required=True, type=Path)
    args = parser.parse_args()
    bins = args.bin_dir.resolve()
    host_version = json.loads(subprocess.check_output([str(bins / "mrcd"), "describe", "--json"]))["version"]
    mailbox_refs = {}
    directory = Path(tempfile.mkdtemp(prefix='mrc-flow-mailbox-'))
    print('evidence:', directory, flush=True)
    env = dict(os.environ, XDG_STATE_HOME=str(directory / 'state'),
               XDG_RUNTIME_DIR=str(directory), MRC_MAILBOX_BIN=str(bins / 'mrc-mailbox'))
    env.pop('MRC_ERROR_SOCKET', None)
    env.pop('MRC_REPORT_PARENT', None)
    host_socket = directory / 'host.sock'

    def endpoint(binary):
        return dict(command=str(bins / binary), args=['invoke'])

    def fixture(name, body):
        path = directory / name
        path.write_text(body)
        return dict(command='/usr/bin/python3', args=[str(path)])

    auth = fixture('auth.py', '''import json,sys
r=json.loads(sys.stdin.readline())
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(account_id='synthetic',access_token='synthetic-only',expires_at=2100000000))))
''')
    turn = fixture('turn.py', '''import json,sys,time
from pathlib import Path
r=json.loads(sys.stdin.readline()); directory=Path(__file__).parent
phase='prepare' if r['config']['settings'].get('output_format') else 'implement'
marker=directory/(phase+'.json')
marker.with_suffix('.tmp').write_text(json.dumps(r));marker.with_suffix('.tmp').replace(marker)
end=time.monotonic()+25
while not (directory/(phase+'.release')).exists():
 if time.monotonic()>end:raise RuntimeError('test did not release fixture Turn')
 time.sleep(.02)
text=json.dumps(dict(outcome='ready',material='Synthetic preparation for boundary verification.')) if phase=='prepare' else 'Synthetic execution complete.'
output=[dict(type='message',id='msg-'+phase,status='completed',role='assistant',content=[dict(type='output_text',text=text,annotations=[])])]
result=dict(result_complete=True,turn=dict(text=text,calls=[],continuation=dict(version=1,provider='openai_responses',output=output)))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=result)))
''')
    runtime = json.loads((ROOT / '../tests/components/setup/fixtures/runtime.json').read_text())
    runtime.update(account='synthetic', auth_endpoint=auth, run_endpoint=endpoint('mrc-run'),
                   launch_cwd=str(directory), context=None)
    runtime['execution'].update(turn_endpoint=turn, execute_endpoint=dict(command='/bin/false', args=[]),
                                max_turns=3, max_tool_calls=0, request_timeout_seconds=30)
    runtime['execution']['settings'].update(model='fixture', reasoning_effort='none')
    submission_config = dict(setup_endpoint=endpoint('mrc-setup'), auth_endpoint=auth,
                             consolidate_endpoint=dict(command='/bin/false', args=[]))
    submit_trace = fresh()
    payload = dict(protocol='mrc-component', version=1, trace_id=submit_trace, operation='run',
                   input=dict(selection=dict(type='standalone'), runtime=dict(type='snapshot', definition=runtime),
                              prompt='Exercise the native Flow child Mailbox binding.'), config=submission_config)
    invocation = dict(endpoint=endpoint('mrc-submit'), payload=payload, reporting_component='mrc-submit')
    flow_config = dict(database_path=str(directory / 'flow.sqlite'), worker_endpoint=endpoint('mrc-flow'),
                       runtime=dict(host_socket_path=str(host_socket), submit_endpoint=endpoint('mrc-submit'),
                                    broker_socket_path=str(directory / 'unused-broker.sock'), submission=submission_config,
                                    runtime_directory=str(directory), tools=payload['input']['tools'], actor_id='model'))

    def host(command, allow_error=False):
        if command['operation'] == 'mailbox_submit':
            instance = command['invocation_id']
            if instance not in mailbox_refs:
                mailbox_refs[instance] = host(dict(operation='mailbox_describe', invocation_id=instance))['mailbox_id']
            command['mailbox_id'] = mailbox_refs[instance]
        trace = command['submission']['invocation']['payload']['trace_id'] if command['operation'] == 'queue_append' else fresh()
        frame = dict(protocol='mrc-host', version=host_version, request_id=fresh(), trace_id=trace, command=command)
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(8)
            sock.connect(str(host_socket))
            sock.sendall((json.dumps(frame) + '\n').encode())
            reply = json.loads(sock.makefile('rb').readline())
        with (directory / 'host-operations.jsonl').open('a') as file:
            file.write(json.dumps(dict(request=frame, response=reply))+'\n')
        assert reply['trace_id'] == trace and reply['request_id'] == frame['request_id'], reply
        result = reply['reply']
        assert allow_error or result['type'] != 'error', reply
        return result

    def flow(operation, value):
        request = dict(protocol='mrc-component', version=1, trace_id=fresh(), operation=operation,
                       input=value, config=flow_config)
        output = subprocess.run([str(bins / 'mrc-flow'), 'invoke'], input=json.dumps(request)+'\n',
                                text=True, capture_output=True, env=env, timeout=15)
        with (directory / 'flow-operations.jsonl').open('a') as file:
            file.write(json.dumps(dict(operation=operation, code=output.returncode,
                                       stdout=output.stdout, stderr=output.stderr))+'\n')
        assert output.returncode == 0, output.stderr + output.stdout
        return json.loads(output.stdout)['result']

    with (directory / 'host.stdout').open('wb') as stdout, (directory / 'host.stderr').open('wb') as stderr:
        process = subprocess.Popen([str(bins / 'mrcd'), '--socket', str(host_socket),
                                    '--queue-database', str(directory / 'queue.sqlite')],
                                   env=env, stdout=stdout, stderr=stderr, start_new_session=True)
        try:
            wait_for(host_socket.exists, 'private Host socket')
            session = host(dict(operation='open_session'))['session_id']
            queue = host(dict(operation='queue_data', command=dict(operation='queue_create')))['result']['queue_id']
            host(dict(operation='queue_append', submission=dict(invocation=invocation, queue_id=queue,
                                                               mailbox=True, text=payload['input']['prompt'])))
            created = flow('flow_create', dict(queue_id=queue, session_id=session,
                                                steps=[dict(item_id=submit_trace)]))
            plan_id = created['id']
            worker = flow('flow_start', dict(id=plan_id))['worker']
            identities = []
            for phase in ['prepare', 'implement']:
                marker = directory / (phase + '.json')
                wait_for(marker.exists, phase + ' real Run reaching Turn')
                turn_request = json.loads(marker.read_text())
                activity = turn_request['trace_id']
                identities.append(activity)
                description = host(dict(operation='mailbox_describe', invocation_id=activity))
                assert description['description']['component'] == 'run', description
                schema = json.dumps(description['description']['schema'])
                assert 'steering' in schema and 'set_reasoning_effort' in schema, description
                inspected = host(dict(operation='inspect', invocation_id=activity))
                assert inspected['activity']['state'] == 'running', inspected
                submitted = host(dict(operation='mailbox_submit', invocation_id=activity, submission_id=fresh(),
                                      interface='run', version=1, command=dict(type='set_reasoning_effort', effort='high')))
                assert submitted['type'] == 'accepted', submitted
                (directory / (phase + '.release')).touch()
            assert len(set(identities)) == 2, identities
            completed = wait_for(lambda: (a if (a := host(dict(operation='inspect', invocation_id=worker))['activity'])['state'] == 'exited' else None),
                                 'native Flow worker settlement')
            assert completed['result']['exit_code'] == 0 and not completed['result']['uncertain'], completed
            assert flow('flow_list', dict(queue_id=queue))['plans'] == [], 'successful plan work should be released'
            for activity in identities:
                settled = host(dict(operation='inspect', invocation_id=activity))
                assert settled['activity']['state'] == 'exited', settled
                assert settled['activity']['result']['exit_code'] == 0 and not settled['activity']['result']['uncertain'], settled
                stale = host(dict(operation='mailbox_submit', invocation_id=activity, submission_id=fresh(),
                                  interface='run', version=1, command=dict(type='steering', text='must not retarget')), True)
                assert stale['type'] == 'error', stale
            (directory / 'result.json').write_text(json.dumps(dict(result='passed', activities=identities,
                                                                  flow=completed), indent=2)+'\n')
            print('PASS: both native Flow child Runs published controls, accepted exact-instance commands, completed, and rejected closed targets.')
        finally:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=5)


if __name__ == '__main__':
    main()
