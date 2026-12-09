#!/usr/bin/env python3
"""Private real-service acceptance; --bins contains current coordinated debug/release builds.
Uses a deterministic Submit-boundary fixture, not credentials or a provider.
"""
import argparse
import base64
import json
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import tempfile
import threading
import time
import unittest
import uuid

BINS = None
ENV = {k: v for k, v in os.environ.items() if k not in (
    'MRC_ERROR_SOCKET', 'MRC_ERROR_UPSTREAM', 'MRC_EMERGENCY_RECEIVER')}


def rpc(path, request):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect(str(path))
        s.sendall((json.dumps(request) + '\n').encode())
        return json.loads(s.makefile('rb').readline())


def ep(name):
    return dict(command=str(BINS / name), args=['invoke'])


WORKER = r'''
import json, sys, time, socket, uuid
from pathlib import Path
r=json.loads(sys.stdin.buffer.readline())
assert '--retention-handoff=local' in sys.argv
print(json.dumps(dict(protocol='mrc-retention',version=1,trace_id=r['trace_id'],socket=None)),flush=True)
ready=json.loads(sys.stdin.buffer.readline());assert ready==dict(protocol='mrc-retention',version=1,trace_id=r['trace_id'])
d=Path(sys.argv[1])
(d/(r['trace_id']+'.json')).write_text(json.dumps(r))
assert r['input']['actor']=={'kind':'model','id':'test-model'}
assert r['result_delivery']=='targets'
if r['input']['prompt']=='ordering-barrier':
    until=time.monotonic()+15
    while not (d/'release-barrier').exists():
        assert time.monotonic()<until, 'ordering fixture deadline'
        time.sleep(.01)
if r['input']['prompt']=='steering-test':
    control=r['config']['control']
    assert control['invocation_id']==r['trace_id']
    def controls(operation, **kw):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(5)
            s.connect(control['socket_path'])
            s.sendall((json.dumps(dict(protocol='mrc-host',version=22,
                request_id=str(uuid.uuid4()),trace_id=r['trace_id'],
                command=dict(operation=operation,invocation_id=r['trace_id'],**kw)))+'\n').encode())
            return json.loads(s.makefile('rb').readline())['reply']
    until=time.monotonic()+10
    while not (d/(r['trace_id']+'.consume')).exists():
        assert time.monotonic()<until, 'steering fixture deadline'
        time.sleep(.01)
    pending=controls('read_controls',finish_if_empty=False)['pending']
    assert len(pending)==1 and pending[0]['command']['type']=='steering'
    (d/(r['trace_id']+'.steering')).write_text(json.dumps(pending))
    assert controls('ack_controls',submission_ids=[pending[0]['submission_id']])['type']=='accepted'
    assert controls('close_controls')['type']=='accepted'
time.sleep(0.4)
for target in r['output_targets']:
    if not target['id'].startswith('runtime-'): continue
    with socket.socket(socket.AF_UNIX) as s:
        s.connect(target['socket_path'])
        for i in range(3):
            record=dict(protocol='mrc-output',version=2,trace_id=r['trace_id'],timestamp_ms=1,
                target_id=target['id'],component='fixture',instance_id='worker',kind='diagnostic',
                surface='diagnostic',values={'':{'index':i,'text':'hello'}})
            s.sendall((json.dumps(record)+'\n').encode())
            time.sleep(0.15)
        record.update(kind='result',surface='result',values={'':{'answer':'done','complete':True}})
        s.sendall((json.dumps(record)+'\n').encode())
'''


class Acceptance(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='mrc-rt-')
        self.d = Path(self.temp.name)
        self.env = dict(ENV, HOME=str(self.d), XDG_STATE_HOME=str(self.d/'state'),
                        XDG_DATA_HOME=str(self.d/'data'), XDG_CONFIG_HOME=str(self.d/'config'))
        self.procs = []
        self.logs = []
        self.host = self.d / 'host.sock'
        self.bd = self.d / 'broker'
        self.broker = self.bd / 'control.sock'
        self.gate = self.d / 'gate.sock'
        self.worker = self.d / 'worker.py'
        self.worker.write_text(WORKER)
        self.start([BINS / 'mrcd', '--socket', self.host, '--queue-database', self.d/'queue.sqlite'], self.host)
        self.start([BINS / 'mrc-broker', '--directory', self.bd], self.broker)
        gate_config = self.d / 'gate.json'
        gate_config.write_text(json.dumps(dict(socket_path=str(self.gate), targets={
            'runtime': dict(command=str(BINS / 'mrc-runtime-client'), args=['invoke'], cwd=None),
            'host': dict(command=str(BINS / 'mrc-host-client'), args=['invoke'], cwd=None)},
            max_connections=8, max_timeout_seconds=300)))
        self.start([BINS / 'mrc-runtime-gate', 'serve', '--config', gate_config], self.gate)
        self.cfg = dict(host_socket_path=str(self.host), broker_socket_path=str(self.broker),
            submit_endpoint=dict(command='/usr/bin/python3', args=[str(self.worker), str(self.d)]),
            submission=dict(setup_endpoint=ep('mrc-setup'), auth_endpoint=ep('mrc-auth'),
                            consolidate_endpoint=ep('mrc-consolidate')),
            runtime_directory=str(self.d), actor_id='test-model', timeout_seconds=2, collection_max_bytes=1048576)

    def start(self, args, path):
        log = open(self.d / ('log-' + str(len(self.logs))), 'w+b')
        self.logs.append(log)
        p = subprocess.Popen([str(a) for a in args], env=self.env, stdout=log, stderr=log)
        self.procs.append(p)
        until = time.monotonic()+10
        while not path.exists():
            self.assertIsNone(p.poll(), self.log_text(log))
            self.assertLess(time.monotonic(), until)
            time.sleep(.01)
        return p

    def log_text(self, f):
        f.flush()
        return Path(f.name).read_text(errors='replace')

    def tearDown(self):
        for p in reversed(self.procs):
            if p.poll() is None:
                p.terminate()
            try:
                p.wait(timeout=15)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait(timeout=5)
        for f in self.logs:
            f.close()
        self.temp.cleanup()

    def invoke(self, operation, inp, gate=True, config=None, ok=True):
        cfg = config or self.cfg
        if gate:
            cfg = dict(runtime=cfg, runtime_gate=dict(adapter_binary=str(BINS/'mrc-runtime-invoke'), socket_path=str(self.gate)))
        request = dict(protocol='mrc-component', version=1, trace_id=str(uuid.uuid4()),
                       request_id='call-'+str(uuid.uuid4()), operation=operation, input=inp, config=cfg)
        p = subprocess.run([str(BINS / ('mrc-tool-runtime' if gate else 'mrc-runtime-client')), 'invoke'],
                           input=(json.dumps(request)+'\n').encode(), capture_output=True, timeout=20, env=self.env)
        if ok:
            self.assertEqual(p.returncode, 0, p.stderr.decode(errors='replace'))
        else:
            self.assertNotEqual(p.returncode, 0)
        return (json.loads(p.stdout)['result'] if p.stdout else {}), p

    def submit(self, **kw):
        return self.invoke('runtime_submit', dict(prompt='work',runtime='test'), **kw)[0]

    def host_inspect(self, h):
        return rpc(self.host, dict(protocol='mrc-host',version=22,request_id=str(uuid.uuid4()),
            trace_id=str(uuid.uuid4()),command=dict(operation='inspect',invocation_id=h['invocation_id'])))['reply']['activity']

    def broker_rpc(self, operation, **kw):
        return rpc(self.broker, dict(protocol='mrc-broker',version=9,request_id=str(uuid.uuid4()),command=dict(operation=operation,**kw)))['reply']

    def finish(self, h):
        until = time.monotonic()+8
        while self.host_inspect(h)['state']!='exited':
            self.assertLess(time.monotonic(),until)
            time.sleep(.03)
        observed=self.host_inspect(h)
        self.assertFalse(observed['result']['uncertain'],observed)
        self.assertEqual(observed['result']['exit_code'],0,observed)
        # Read repeatedly: process settlement does not pretend to fence Broker ingestion.
        offset=0
        data=b''
        for _ in range(30):
            r,_=self.invoke('runtime_read',dict(handle=h,offset=offset,max_bytes=79,wait_ms=20))
            data+=base64.b64decode(r['data_base64'])
            offset=r['next_offset']
            if data.endswith(b'\n'):
                records=[json.loads(l) for l in data.splitlines()]
                if records and records[-1]['kind']=='result':
                    return r,records
        self.fail('did not retrieve final result')

    def goal(self, operation, input):
        if operation=='goal_create' and not (self.d/'goals.sqlite').exists():
            self.goal('database_init',dict(create_only=True))
        request=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),
                     operation=operation,input=input,config=dict(database_path=str(self.d/'goals.sqlite')))
        p=subprocess.run([BINS/'mrc-goal','invoke'],input=(json.dumps(request)+'\n').encode(),
                         stdout=subprocess.PIPE,stderr=subprocess.PIPE,env=self.env,timeout=5)
        self.assertEqual(p.returncode,0,p.stderr.decode())
        return json.loads(p.stdout)['result']

    def test_goal_submission_waits_as_independent_unit_with_fresh_goal_selection(self):
        self.check_goal_submission_order(gate=True)

    def test_goal_submission_direct_client(self):
        self.check_goal_submission_order(gate=False)

    def check_goal_submission_order(self,gate):
        session=self.host_command(dict(operation='open_session'))['session_id']
        goal=self.goal('goal_create',dict(definition=dict(name='/test/target',instructions='test',locations=[],
            runtime_ref='goal-profile',scope_id='goal-scope',model='goal-model',reasoning_effort='low',tool_profiles=[])))['goal']
        goal=self.goal('goal_resources_set',dict(goal=dict(id=goal['id']),expected_revision=goal['revision'],
            resources=dict(session_id=session,queue_ids=[],flow_ids=[],cron_ids=[])))['goal']
        cfg=dict(self.cfg,current_session_id='deliberately-wrong-session',goals=dict(endpoint=ep('mrc-goal'),
            config=dict(database_path=str(self.d/'goals.sqlite')),tools=dict(type='goal',directory=str(self.d),default_profiles=[])))
        first,_=self.invoke('runtime_submit',dict(prompt='ordering-barrier',runtime='test',session_id=session))
        h1=first['handle']
        end=time.monotonic()+5
        while not (self.d/(h1['invocation_id']+'.json')).exists():
            self.assertLess(time.monotonic(),end);time.sleep(.01)
        second,_=self.invoke('runtime_submit_goal',dict(goal=dict(name='/test/target'),prompt='next-unit'),config=cfg,gate=gate)
        h2=second['handle'];self.assertTrue(second['submitted'])
        units=self.host_command(dict(operation='unit_status',session_id=session))
        self.assertEqual(units['active'],h1['invocation_id'])
        self.assertEqual(units['waiting'],[h2['invocation_id']])
        self.assertFalse((self.d/(h2['invocation_id']+'.json')).exists())
        self.assertEqual(self.host_command(dict(operation='inspect',invocation_id=h1['invocation_id']))['activity']['state'],'running')
        (self.d/'release-barrier').touch()
        self.finish(h1)
        self.finish(h2)
        prepared=json.loads((self.d/(h2['invocation_id']+'.json')).read_text())
        self.assertEqual(prepared['input']['selection'],dict(type='goal',endpoint=ep('mrc-goal'),
            config=cfg['goals']['config'],goal=dict(id=goal['id']),expected_revision=None))
        self.assertEqual(prepared['input']['tools'],cfg['goals']['tools'])
        self.assertNotIn('scope_id',prepared['input']['selection'])
        self.assertNotIn('parent',prepared['input'])
        self.assertEqual(prepared['config']['control']['session_id'],session)
        self.assertEqual(prepared['input']['actor'],dict(kind='model',id='test-model'))
        for handle in [h1,h2]:self.invoke('runtime_release',dict(handle=handle))

    def host_command(self,command):
        return rpc(self.host,dict(protocol='mrc-host',version=22,request_id=str(uuid.uuid4()),trace_id=str(uuid.uuid4()),command=command))['reply']

    def test_goal_submission_rejects_missing_association_and_preserves_goal_failure(self):
        cfg=dict(self.cfg,goals=dict(endpoint=ep('mrc-goal'),config=dict(database_path=str(self.d/'goals.sqlite')),
            tools=dict(type='goal',directory=str(self.d),default_profiles=[])))
        goal=self.goal('goal_create',dict(definition=dict(name='/test/no-session',instructions='test',locations=[],
            runtime_ref='test',scope_id='scope')))['goal']
        before=set(self.d.glob('*.json'))
        for selector in [dict(id=goal['id']),dict(name='/test/missing')]:
            req=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),request_id=str(uuid.uuid4()),
                operation='runtime_submit_goal',input=dict(goal=selector,prompt='x'),config=cfg)
            p=subprocess.run([BINS/'mrc-runtime-client','invoke'],input=(json.dumps(req)+'\n').encode(),
                stdout=subprocess.PIPE,stderr=subprocess.PIPE,env=self.env,timeout=5)
            self.assertNotEqual(p.returncode,0)
            self.assertFalse(json.loads(p.stdout)['result']['result_complete'])
            self.assertIn(b'goal_session_missing' if 'id' in selector else b'not_found',p.stderr)
        self.assertEqual(set(self.d.glob('*.json')),before)

    def test_detach_collection_and_model_provenance(self):
        r=self.submit()
        h=r['handle']
        self.assertTrue(r['submitted'])
        self.assertNotEqual(self.host_inspect(h)['state'],'exited')
        r,records=self.finish(h)
        self.assertEqual([v['values']['']['index'] for v in records[:-1]],[0,1,2])
        self.assertEqual(records[-1]['values']['']['answer'],'done')
        payload=json.loads((self.d/(h['invocation_id']+'.json')).read_text())
        self.assertEqual(payload['input']['actor'],dict(kind='model',id='test-model'))
        self.assertEqual(payload['input']['runtime']['name'],'test')
        self.assertEqual(len(payload['output_targets']),1)
        self.assertEqual(payload['config']['control'],dict(socket_path=str(self.host),invocation_id=h['invocation_id']))  # activity mailbox is Goal/session independent
        released,_=self.invoke('runtime_release',dict(handle=h))
        self.assertTrue(released['released'])
        self.assertEqual(self.broker_rpc('inspect',target_id='runtime-'+h['invocation_id'])['type'],'error')

    def host_tool(self, operation, inp):
        request=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),
            request_id=str(uuid.uuid4()),operation=operation,input=inp,
            config=dict(host=dict(host_socket_path=str(self.host)),runtime_gate=dict(
                adapter_binary=str(BINS/'mrc-runtime-invoke'),socket_path=str(self.gate))))
        p=subprocess.run([str(BINS/'mrc-tool-host'),'invoke'],
            input=(json.dumps(request)+'\n').encode(),capture_output=True,timeout=20,env=self.env)
        self.assertEqual(p.returncode,0,p.stderr.decode(errors='replace'))
        return json.loads(p.stdout)['result']

    def check_session_submission_steering(self, gate):
        session_id=rpc(self.host,dict(protocol='mrc-host',version=22,request_id=str(uuid.uuid4()),trace_id=str(uuid.uuid4()),command=dict(operation='open_session')))['reply']['session_id']
        result,_=self.invoke('runtime_submit',dict(prompt='steering-test',runtime='test',session_id=session_id),gate=gate)
        self.assertTrue(result['submitted'])
        h=result['handle']
        observed,_=self.invoke('runtime_read',dict(handle=h,wait_ms=0))
        activity=observed['activity']
        self.assertEqual(activity['session_id'],session_id)
        self.assertNotEqual(activity['state'],'exited')
        target=dict(invocation_id=h['invocation_id'])
        self.assertEqual(self.host_tool('activity_controls',target)['pending'],[])
        submission=str(uuid.uuid4())
        text='Check the failing test first. 日本語 🦀'
        self.assertEqual(self.host_tool('activity_steer',dict(**target,submission_id=submission,text=text)),
            dict(type='steering_requested',**target,submission_id=submission))
        snapshot=self.host_tool('activity_controls',target)
        expected=[dict(submission_id=submission,command=dict(type='steering',text=text))]
        self.assertEqual(snapshot['pending'],expected)
        self.assertEqual(snapshot['acknowledged'],[])
        self.assertFalse(snapshot['closed'])
        (self.d/(h['invocation_id']+'.consume')).touch()
        until=time.monotonic()+8
        while True:
            snapshot=self.host_tool('activity_controls',target)
            if submission in snapshot['acknowledged'] and snapshot['closed']:
                break
            self.assertLess(time.monotonic(),until)
            time.sleep(.02)
        self.assertEqual(snapshot['pending'],[])
        r,records=self.finish(h)
        self.assertEqual(r['activity']['result']['exit_code'],0)
        self.assertEqual(records[-1]['values']['']['answer'],'done')
        payload=json.loads((self.d/(h['invocation_id']+'.json')).read_text())
        self.assertEqual(payload['config']['control'],dict(socket_path=str(self.host),session_id=session_id,**target))
        self.assertEqual(json.loads((self.d/(h['invocation_id']+'.steering')).read_text()),expected)
        released,_=self.invoke('runtime_release',dict(handle=h))
        self.assertTrue(released['released'])

    def test_session_submission_steering_through_gate(self):
        self.check_session_submission_steering(gate=True)

    def test_session_submission_steering_direct_client(self):
        self.check_session_submission_steering(gate=False)

    def test_execute_discovers_and_routes_runtime_tool(self):
        tool=str(BINS/'mrc-tool-runtime')
        session_id=rpc(self.host,dict(protocol='mrc-host',version=22,request_id=str(uuid.uuid4()),trace_id=str(uuid.uuid4()),command=dict(operation='open_session')))['reply']['session_id']
        cfg=dict(paths=[tool],runtime=dict(gate_sockets=dict(runtime=str(self.gate))),
                 tool_config={tool:dict(runtime=self.cfg)},session_id=session_id)
        def execute(op, inp):
            req=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),request_id='outer',operation=op,input=inp,config=cfg)
            p=subprocess.run([str(BINS/'mrc-execute'),'invoke'],input=(json.dumps(req)+'\n').encode(),capture_output=True,env=self.env,timeout=20)
            self.assertEqual(p.returncode,0,p.stderr.decode(errors='replace'))
            return json.loads(p.stdout)['result']
        discovery=execute('describe',{})['discovery']
        self.assertEqual({r['description']['runtime_target'] for r in discovery['catalog']['registrations']},{'runtime'})
        self.assertEqual({r['description']['name'] for r in discovery['catalog']['registrations']},{'runtime_submit','runtime_submit_goal','runtime_read','runtime_release'})
        batch=execute('execute',dict(calls=[dict(id='submit',name='runtime_submit',arguments=dict(prompt='work',runtime='test'))]))['batch']
        result=batch['results'][0]
        self.assertEqual(result['status'],'completed',result)
        response=result['response']
        h=response['result']['handle']
        self.assertEqual(self.host_inspect(h)['session_id'],session_id)
        self.finish(h)
        payload=json.loads((self.d/(h['invocation_id']+'.json')).read_text())
        self.assertEqual(payload['config']['control']['session_id'],session_id)

    def test_refuse_release_while_running(self):
        r=self.submit()
        h=r['handle']
        result,p=self.invoke('runtime_release',dict(handle=h),ok=False)
        self.assertFalse(result['released'])
        self.assertIn(b'conflict',p.stderr)
        self.finish(h)

    def test_stale_collection_handle(self):
        r=self.submit()
        h=r['handle']
        bad=dict(h,collection_id=str(uuid.uuid4()))
        result,_=self.invoke('runtime_read',dict(handle=bad),ok=False)
        self.assertEqual(result['handle'],bad)
        self.finish(h)

    def test_missing_host_fails_before_admission(self):
        cfg=dict(self.cfg,host_socket_path=str(self.d/'absent.sock'))
        r,_=self.invoke('runtime_submit',dict(prompt='x',runtime='test'),config=cfg,ok=False)
        self.assertFalse(r['submitted'])
        self.assertIsNotNone(r['handle'])
        self.assertEqual(list(self.d.glob('????????-*.json')),[])

    def test_disabled_collection_is_not_recreated_by_read(self):
        h=self.submit()['handle']
        self.broker_rpc('configure_collection',target_id='runtime-'+h['invocation_id'],enabled=False)
        r,_=self.invoke('runtime_read',dict(handle=h),ok=False)
        self.assertIsNone(r['collection'])
        self.assertIsNone(self.broker_rpc('inspect',target_id='runtime-'+h['invocation_id'])['endpoint']['collection'])

    def test_collection_overflow_is_explicit_not_application_failure(self):
        cfg=dict(self.cfg,collection_max_bytes=1)
        h=self.submit(config=cfg)['handle']
        until=time.monotonic()+8
        while self.host_inspect(h)['state']!='exited':
            self.assertLess(time.monotonic(),until)
            time.sleep(.03)
        r,_=self.invoke('runtime_read',dict(handle=h))
        self.assertEqual(r['collection']['stopped'],'limit')
        self.assertGreater(r['collection']['dropped_records'],0)
        self.assertEqual(r['activity']['result']['exit_code'],0)
        self.assertEqual(base64.b64decode(r['data_base64']),b'')

    def test_host_unavailable_does_not_hide_retained_output(self):
        h=self.submit()['handle']
        self.finish(h)
        cfg=dict(self.cfg,host_socket_path=str(self.d/'absent.sock'))
        r,_=self.invoke('runtime_read',dict(handle=h),config=cfg,ok=False)
        self.assertGreater(len(base64.b64decode(r['data_base64'])),0)
        self.assertIsNone(r['activity'])
        self.assertFalse(r['result_complete'])

    def test_broker_unavailable_does_not_hide_process_status(self):
        h=self.submit()['handle']
        self.finish(h)
        cfg=dict(self.cfg,broker_socket_path=str(self.d/'absent.sock'))
        r,_=self.invoke('runtime_read',dict(handle=h),config=cfg,ok=False)
        self.assertEqual(r['activity']['state'],'exited')
        self.assertIsNone(r['data_base64'])
        self.assertFalse(r['result_complete'])

    def test_direct_runtime_client_uses_same_composition(self):
        h=self.submit(gate=False)['handle']
        self.finish(h)

    def test_input_cannot_override_actor_or_supply_socket(self):
        for extra in [dict(actor=dict(kind='user')),dict(host_socket_path='/bad.sock')]:
            r,p=self.invoke('runtime_submit',dict(prompt='x',runtime='test',**extra),ok=False)
            self.assertEqual(p.returncode,2)
        self.assertEqual(self.broker_rpc('list')['target_ids'],[])

    def test_lost_submit_ack_preserves_handle_without_retry(self):
        proxy=self.d/'proxy.sock'
        listener=socket.socket(socket.AF_UNIX)
        listener.bind(str(proxy))
        listener.listen()
        listener.settimeout(.2)
        stop=threading.Event()
        workers=[]
        def connection(s):
            with s, socket.socket(socket.AF_UNIX) as upstream:
                s.settimeout(10)
                line=s.makefile('rb').readline()
                req=json.loads(line)
                upstream.connect(str(self.host))
                upstream.sendall(line)
                if req['command']['operation']=='submit':
                    upstream.makefile('rb').readline()
                    return  # admission happened, acknowledgement intentionally lost
                while not stop.is_set():
                    ready,_,_=select.select([s,upstream],[],[],.1)
                    for source in ready:
                        data=source.recv(65536)
                        if not data:return
                        (upstream if source is s else s).sendall(data)
        def serve():
            while not stop.is_set():
                try:s,_=listener.accept()
                except socket.timeout:continue
                t=threading.Thread(target=connection,args=(s,));t.start();workers.append(t)
        t=threading.Thread(target=serve);t.start()
        try:
            cfg=dict(self.cfg,host_socket_path=str(proxy))
            result,p=self.invoke('runtime_submit',dict(prompt='x',runtime='test'),config=cfg,ok=False)
            self.assertIsNotNone(result['handle'])
            self.assertFalse(result['submitted'])
            self.assertIn(b'uncertain',p.stderr)
            self.finish(result['handle'])
            files=list(self.d.glob(result['handle']['invocation_id']+'.json'))
            self.assertEqual(len(files),1)
        finally:
            stop.set();t.join(timeout=3)
            for w in workers:w.join(timeout=3)
            listener.close()


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--bins',type=Path,required=True)
    args,rest=parser.parse_known_args()
    BINS=args.bins.resolve()
    unittest.main(argv=['acceptance.py']+rest)
