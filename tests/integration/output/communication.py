#!/usr/bin/env python3
"""Public-protocol acceptance: broker, host, concurrent outputs, explicit registration lifetime and CLI.
Build first: make PROFILE=debug ALL=1. Optional --bin-dir selects shared binaries.
Uses synthetic Auth/Turn; no network/provider/credentials. Exit 77: sockets forbidden.
"""
import argparse
import errno
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import uuid

SOURCE = Path(__file__).resolve().parents[3] / "components"
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--bin-dir', type=Path)
args = parser.parse_args()

def binary(owner, name=None):
    return str((args.bin_dir / (name or 'mrc-' + owner) if args.bin_dir else SOURCE / owner / 'target/debug' / (name or 'mrc-' + owner)).resolve())

def tid():
    return str(uuid.uuid4())

def endpoint(command):
    return dict(command=str(command), args=['invoke'])

def envelope(operation, data=None, config=None, trace=None):
    return dict(protocol='mrc-component', version=1, trace_id=trace or tid(), operation=operation, input=data or {}, config=config or {})

class Connection:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.settimeout(8)
        self.socket.connect(str(path))
        self.reader = self.socket.makefile('rb')
    def send(self, value):
        self.socket.sendall((json.dumps(value) + '\n').encode())
    def receive(self):
        line = self.reader.readline(34 * 1024 * 1024 + 1)
        assert line.endswith(b'\n'), 'missing bounded response frame'
        return json.loads(line)
    def close(self):
        self.reader.close()
        self.socket.close()

def host(path, command, trace=None, hold=False):
    c = Connection(path)
    c.send(dict(protocol='mrc-host', version=5, trace_id=trace or tid(), command=command))
    reply = c.receive()['reply']
    if hold:
        return reply, c
    c.close()
    assert reply['type'] != 'error', reply
    return reply

def broker(path, command, hold=False):
    c = Connection(path)
    c.send(dict(protocol='mrc-broker', version=5, command=command))
    reply = c.receive()['reply']
    assert reply['type'] != 'error', reply
    if hold:
        return reply, c
    c.close()
    return reply

def wait_until(predicate, seconds=8):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = predicate()
        if value:
            return value
        time.sleep(.02)
    raise AssertionError('condition did not complete before deadline')

def settled(path, trace):
    value = host(path, dict(operation='inspect', invocation_id=trace))['activity']
    return value.get('result')

try:
    probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    probe.close()
except PermissionError:
    print('SKIP: environment prohibits Unix sockets; run this acceptance test on Linux locally.')
    raise SystemExit(77)

with tempfile.TemporaryDirectory(prefix='mrc-') as temp:
    root = Path(temp)
    broker_dir = root / 'b'
    broker_socket = broker_dir / 'control.sock'
    host_socket = root / 'host.sock'
    registry = root / 'registrations.json'
    processes = []
    attachments = []
    logs = []
    def launch(command, path):
        log = path.open('w+')
        logs.append(log)
        process = subprocess.Popen(command, stdout=log, stderr=log)
        processes.append(process)
        return process
    def fixture(name, source):
        path = root / name
        path.write_text(source)
        path.chmod(0o700)
        return path
    def invoke(owner, request):
        result = subprocess.run([binary(owner), 'invoke'], input=json.dumps(request)+'\n', text=True, capture_output=True, timeout=20)
        assert result.returncode == 0, (owner, result.stderr)
        return json.loads(result.stdout)['result']
    try:
        bp = launch([binary('broker'), '--directory', str(broker_dir)], root/'broker.log')
        hp = launch([binary('host', 'mrcd'), '--socket', str(host_socket)], root/'host.log')
        wait_until(lambda: broker_socket.exists() and host_socket.exists())
        opened = broker(broker_socket, dict(operation='open', target_id='monitor'))
        path = opened['socket_path']
        _, receiver = broker(broker_socket, dict(operation='attach', target_id='monitor'), True)
        attachments.append(receiver)
        target = dict(id='monitor', socket_path=path, select=dict(kinds=['diagnostic'], components=[]))
        registration = dict(operation='register', target_id='monitor', host_socket=str(host_socket), select=target['select'], scope=dict(type='all'))
        for _ in range(2):
            assert broker(broker_socket, registration)['type'] == 'registered'
        emitter = fixture('emitter', '''#!/usr/bin/env python3
import json,pathlib,socket,sys,time
r=json.loads(sys.stdin.readline());root=pathlib.Path(__file__).parent
(root/r['trace_id']).write_text(json.dumps(r))
time.sleep(.25)
for component in ['fixture-a','fixture-b']:
 for t in r.get('output_targets',[]):
  if 'diagnostic' not in t['select']['kinds']:continue
  if t['select']['components'] and component not in t['select']['components']:continue
  try:
   s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM);s.settimeout(.2);s.connect(t['socket_path'])
   for n in range(2):
    record=dict(protocol='mrc-output',version=2,trace_id=r['trace_id'],timestamp_ms=1,target_id=t['id'],component=component,instance_id=component,kind='diagnostic',surface='diagnostic',values={'':dict(index=n)})
    s.sendall((json.dumps(record)+'\\n').encode())
   s.close()
  except OSError:pass
''')
        def submit(goal='same-goal'):
            trace = tid()
            invocation = dict(endpoint=endpoint(emitter), cwd=None, payload=envelope('fixture', trace=trace))
            reply = host(host_socket, dict(operation='submit', invocation=invocation, goal_id=goal, mailbox=False), trace)
            assert reply == dict(type='submitted', invocation_id=trace)
            return trace
        first, second = submit(), submit()
        wait_until(lambda: (root/first).exists() and (root/second).exists())
        records = [receiver.receive() for _ in range(8)]
        assert {r['trace_id'] for r in records} == {first, second}
        for trace in [first, second]:
            for component in ['fixture-a', 'fixture-b']:
                assert [r['values']['']['index'] for r in records if r['trace_id']==trace and r['component']==component] == [0,1]
            assert wait_until(lambda: settled(host_socket, trace))['exit_code'] == 0
        third = submit('another-goal')
        assert wait_until(lambda: settled(host_socket, third))['exit_code'] == 0
        assert json.loads((root/third).read_text())['output_targets'] == [target]
        for _ in range(4): receiver.receive()
        # Endpoint survives detach; a later attachment receives only new records.
        receiver.close()
        attachments.remove(receiver)
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as producer:
            producer.connect(path)
            marker = dict(records[0], values={'':dict(marker='missed')})
            producer.sendall((json.dumps(marker)+'\n').encode())
        time.sleep(.1)
        _, receiver = broker(broker_socket, dict(operation='attach', target_id='monitor'), True)
        attachments.append(receiver)
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as producer:
            producer.connect(path)
            marker = dict(records[0], values={'':dict(marker='new')})
            producer.sendall((json.dumps(marker)+'\n').encode())
        assert receiver.receive()['values'][''] == dict(marker='new')
        # A missing pathname is restored without changing its consumer subscription.
        os.unlink(path)
        wait_until(lambda: Path(path).exists())
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as producer:
            producer.connect(path)
            producer.sendall((json.dumps(marker)+'\n').encode())
        assert receiver.receive()['values'][''] == dict(marker='new')
        # Replacing a declaration takes effect at the next admission.
        narrowed = dict(registration, scope=dict(type='goal', goal_id='one-goal'))
        broker(broker_socket, narrowed)
        unmatched = submit('another-goal')
        assert wait_until(lambda: settled(host_socket, unmatched))['exit_code'] == 0
        assert json.loads((root/unmatched).read_text()).get('output_targets',[]) == []
        broker(broker_socket, registration)
        # A self-managed receiver uses the same Host contract. No listener required
        # for registration/admission; delivery failure is not execution failure.
        direct = dict(target=dict(target, socket_path=str(root/'absent.sock')), scope=dict(type='goal', goal_id='direct'))
        presence_reply, presence_connection = host(host_socket, dict(operation='acquire_presence'), hold=True)
        presence = presence_reply['presence_id']
        direct_ref = host(host_socket, dict(operation='register', presence_id=presence, registration=direct))['reference']
        own = submit('direct')
        assert wait_until(lambda: settled(host_socket, own))['exit_code'] == 0
        assert len(json.loads((root/own).read_text())['output_targets']) == 2
        for _ in range(4): receiver.receive()
        host(host_socket, dict(operation='unregister', reference=direct_ref))
        host(host_socket, dict(operation='release_presence', presence_id=presence))
        presence_connection.close()
        # Real Goal -> CLI -> Host -> Submit -> Run; only provider boundaries synthetic.
        fixture_backend = fixture('backend', '''#!/usr/bin/env python3
import json,pathlib,sys,time
r=json.loads(sys.stdin.readline());root=pathlib.Path(__file__).parent
p=dict(protocol='mrc-component',version=1,trace_id=r['trace_id'])
if 'request_id' in r:p['request_id']=r['request_id']
if r['operation']=='credentials':p['result']=dict(account_id=r['input']['account_id'],access_token='synthetic-secret',expires_at=4102444800)
elif r['operation']=='turn':
 (root/('turn-'+r['trace_id'])).write_text('entered')
 time.sleep(.5)
 users=[x['message']['content'] for x in r['input']['context'] if x.get('type')=='message' and x['message']['role']=='user']
 text='answer: '+' | '.join(users)
 p['result']=dict(result_complete=True,turn=dict(text=text,calls=[],continuation=dict(version=1,provider='openai_responses',output=[dict(type='message',role='assistant',status='completed',content=[dict(type='output_text',text=text)])])))
else:raise AssertionError(r['operation'])
print(json.dumps(p))
''')
        goal_config = dict(database_path=str(root/'goals.sqlite'))
        invoke('goal', envelope('database_init', config=goal_config))
        invoke('goal', envelope('goal_create', dict(definition=dict(name='demo', instructions='test', scope_id='scope', runtime_ref='demo', account='fixture', model='fixture', reasoning_effort='none', locations=[])), goal_config))
        profiles = root/'profiles'
        profiles.mkdir()
        runtime = json.loads((SOURCE/'../tests/components/submit/fixtures/standalone.json').read_text())['input']['runtime']['definition']
        runtime.update(auth_endpoint=endpoint(fixture_backend), run_endpoint=endpoint(binary('run')), account='fixture')
        runtime['execution'].update(turn_endpoint=endpoint(fixture_backend), execute_endpoint=endpoint(binary('execute')))
        (profiles/'demo.json').write_text(json.dumps(runtime))
        environment = dict(os.environ)
        environment['PATH'] = os.pathsep.join([str(Path(binary(c)).parent) for c in ['submit','auth','consolidate','setup']])+os.pathsep+environment.get('PATH','')
        cli = [binary('cli'), '--host', str(host_socket), '--broker', str(broker_socket), '--runtime-directory', str(profiles), '--goal-binary', binary('goal'), '--goal-database', goal_config['database_path'], '--receiver', 'acceptance']
        asking = subprocess.Popen(cli+['ask','demo','--','first prompt'], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=environment)
        processes.append(asking)
        turn = wait_until(lambda: next(root.glob('turn-*'), None))
        activity = turn.name.removeprefix('turn-')
        steering = subprocess.run([binary('cli'),'--host',str(host_socket),'steer',activity,'--','additional instruction'], capture_output=True, text=True, timeout=10)
        assert steering.returncode == 0, steering.stderr
        out, err = asking.communicate(timeout=20)
        assert asking.returncode == 0, (out, err)
        assert 'answer:' in out and 'additional instruction' in out and 'synthetic-secret' not in out+err
        # Live presence does not survive Host restart; Broker re-advertises desired endpoints.
        for c in attachments[:]:
            c.close()
            attachments.remove(c)
        hp.terminate(); hp.wait(timeout=10)
        hp = launch([binary('host','mrcd'),'--socket',str(host_socket)],root/'host-restart.log')
        wait_until(lambda: host_socket.exists())
        wait_until(lambda: any(r['target']['id']=='monitor' for r in host(host_socket,dict(operation='registrations'))['registrations']))
        bp.terminate(); bp.wait(timeout=10)
        bp = launch([binary('broker'),'--directory',str(broker_dir)],root/'broker-restart.log')
        wait_until(lambda: broker_socket.exists())
        assert broker(broker_socket,dict(operation='open',target_id='monitor'))['socket_path']==path
        wait_until(lambda: any(r['target']['id']=='monitor' for r in host(host_socket,dict(operation='registrations'))['registrations']))
        fourth=submit()
        assert wait_until(lambda: settled(host_socket,fourth))['exit_code']==0
        assert target in json.loads((root/fourth).read_text())['output_targets']
        # Interrupted explicit deletion retains its intent, never resurrects the
        # endpoint, and removes the advertisement after Host becomes available.
        hp.terminate(); hp.wait(timeout=10)
        c = Connection(broker_socket)
        c.send(dict(protocol='mrc-broker',version=5,command=dict(operation='delete',target_id='monitor')))
        assert c.receive()['reply']['code'] == 'registration_unavailable'
        c.close()
        bp.kill(); bp.wait(timeout=10)
        bp = launch([binary('broker'),'--directory',str(broker_dir)],root/'broker-delete-restart.log')
        wait_until(lambda: broker_socket.exists())
        hp = launch([binary('host','mrcd'),'--socket',str(host_socket)],root/'host-delete-restart.log')
        wait_until(lambda: host_socket.exists())
        wait_until(lambda: not any(r['target']['socket_path']==path for r in host(host_socket,dict(operation='registrations'))['registrations']))
        wait_until(lambda: 'monitor' not in broker(broker_socket,dict(operation='list'))['target_ids'])
        assert not Path(path).exists()
        broker(broker_socket,dict(operation='delete',target_id='monitor'))  # idempotent
        assert 'monitor' not in broker(broker_socket,dict(operation='list'))['target_ids']
        print('PASS: concurrency, frozen selection, explicit lifetime, restore/delete recovery, live fanout, no replay, durable endpoints/live presence, CLI prompt and steering')
    except BaseException:
        for log in logs:
            log.flush(); log.seek(0)
            print(log.read(), end='')
        raise
    finally:
        for c in attachments:
            c.close()
        for process in processes:
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=10)
                except subprocess.TimeoutExpired: process.kill(); process.wait()
        for log in logs:
            log.close()
