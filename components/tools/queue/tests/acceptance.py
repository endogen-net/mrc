#!/usr/bin/env python3
"""Private Gate → runtime-client → real Host Queue acceptance.
Build Submit, Host, Gate, Execute, runtime-client and queue tool into --bins first.
The child is a deterministic Submit/control-boundary fixture, not a provider Run.
"""
import argparse,json,os,socket,subprocess,sys,tempfile,time,uuid
from pathlib import Path


def run(bins):
    with tempfile.TemporaryDirectory(prefix='mrc-queue-tools-') as tmp:
        d=Path(tmp)
        env={k:v for k,v in os.environ.items() if not k.startswith(('MRC_ERROR_','MRC_EMERGENCY_'))}
        env["PATH"]=str(bins)+os.pathsep+env.get("PATH","")
        host_version=json.loads(subprocess.check_output([str(bins/"mrcd"),"describe","--json"],env=env))["version"]
        env.update(XDG_STATE_HOME=str(d/'state'),XDG_CONFIG_HOME=str(d/'config'),HOME=str(d))
        procs=[]; logs=[]
        def launch(args,path):
            log=open(d/f'log-{len(logs)}','w+b');logs.append(log)
            p=subprocess.Popen(list(map(str,args)),stdout=log,stderr=log,env=env);procs.append(p)
            deadline=time.monotonic()+8
            while not path.exists():
                assert p.poll() is None,Path(log.name).read_text()
                assert time.monotonic()<deadline
                time.sleep(.01)
        host=d/'host.sock';gate=d/'gate.sock'
        worker=d/'worker.py'
        worker.write_text('''import json,sys,time,socket,uuid,subprocess
from pathlib import Path
r=json.loads(sys.stdin.readline())
if r['operation']=='queue':
 p=subprocess.run([sys.argv[2],'invoke'],input=(json.dumps(r)+'\\n').encode());sys.exit(p.returncode)
assert '--retention-handoff=local' in sys.argv
print(json.dumps(dict(protocol='mrc-retention',version=1,trace_id=r['trace_id'],socket=None)),flush=True)
ready=json.loads(sys.stdin.readline());assert ready==dict(protocol='mrc-retention',version=1,trace_id=r['trace_id'])
d=Path(sys.argv[1])
assert r['input']['actor']=={'kind':'model','id':'queue-test'}
assert r['input']['submission']['path']=='queue'
control=r['mailbox'];assert control['invocation_id']==r['trace_id']
mailbox_version=json.loads(subprocess.check_output(['mrc-mailbox','describe','--json']))['version']
def rpc(command):
 command.update(mailbox_id=control['mailbox_id'],instance_id=r['trace_id'])
 with socket.socket(socket.AF_UNIX) as sock:
  sock.connect(control['socket_path'])
  request=dict(protocol='mrc-mailbox',version=mailbox_version,request_id=str(uuid.uuid4()),trace_id=r['trace_id'],command=command)
  sock.sendall((json.dumps(request)+'\\n').encode())
  return json.loads(sock.makefile('rb').readline())['reply']
description=next(v for v in json.loads(subprocess.check_output(['mrc-run','describe','--json']))['live_interfaces'] if v['interface']=='run')
assert rpc(dict(type='publish_description',description=description))['type']=='accepted'
(d/(r['trace_id']+'.json')).write_text(json.dumps(r))
for _ in range(80):
 reply=rpc(dict(type='read',finish_if_empty=False))
 if reply['pending']:
  assert reply['pending'][0]['command']['type']=='steering'
  (d/'steering.json').write_text(json.dumps(reply['pending']))
  rpc(dict(type='ack',submission_ids=[m['submission_id'] for m in reply['pending']]))
  break
 time.sleep(.05)
''')
        ep=dict(command='/bin/false',args=['invoke'])
        cfg=dict(host_socket_path=str(host),broker_socket_path=str(d/'unused-broker.sock'),
            submit_endpoint=dict(command='/usr/bin/python3',args=[str(worker),str(d),str(bins/'mrc-submit')]),
            submission=dict(setup_endpoint=ep,auth_endpoint=ep,consolidate_endpoint=ep),
            runtime_directory=str(d),actor_id='queue-test',timeout_seconds=3)
        def invoke(name,inp,ok=True):
            request=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),request_id=str(uuid.uuid4()),operation=name,input=inp,
                config=dict(runtime_gate=dict(adapter_binary=str(bins/'mrc-runtime-invoke'),socket_path=str(gate)),runtime=cfg))
            p=subprocess.run([str(bins/'mrc-tool-queue'),'invoke'],input=(json.dumps(request)+'\n').encode(),capture_output=True,env=env,timeout=12)
            assert (p.returncode==0)==ok,(name,p.returncode,p.stderr.decode(),p.stdout.decode())
            return json.loads(p.stdout)['result']
        def status():return invoke('queue_list',dict(queue_id=queue_id))['queue']
        try:
            launch([bins/'mrcd','--socket',host,'--queue-database',d/'queue.sqlite'],host)
            gc=d/'gate.json';gc.write_text(json.dumps(dict(socket_path=str(gate),targets=dict(runtime=dict(command=str(bins/'mrc-runtime-client'),args=['invoke'],cwd=None)),max_connections=8,max_timeout_seconds=300)))
            launch([bins/'mrc-runtime-gate','serve','--config',gc],gate)
            discovery=subprocess.run([str(bins/'mrc-tool-queue'),'invoke'],input=(json.dumps(dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),operation='describe_tools',input={},config={}))+'\n').encode(),capture_output=True,env=env,check=True)
            tools=json.loads(discovery.stdout)['result']['tools'];assert len(tools)==14
            assert {t['name'] for t in tools}=={'queue_create','queue_collections','queue_rename','queue_move','queue_clear','queue_add','queue_list','queue_read','queue_edit','queue_delete','queue_restore','queue_start','queue_stop','queue_autostart'}
            assert all(t['runtime_target']=='runtime' for t in tools)
            queue_id=invoke('queue_create',{})['queue_id']
            pages=invoke('queue_create',{})['queue_id']
            todo=invoke('queue_create',dict(name='todo'))['queue_id']
            metadata=invoke('queue_collections',dict(queue_ids=[queue_id,todo]))['queue_collections']
            assert metadata[0]['name'] is None and metadata[1]['name']=='todo'
            renamed=invoke('queue_rename',dict(queue_id=todo,name='later',expected_revision=0))['queue_collections'][0]
            assert renamed['queue_id']==todo and renamed['name']=='later' and renamed['revision']==1
            invoke('queue_rename',dict(queue_id=todo,name='stale',expected_revision=0),ok=False)
            first=invoke('queue_add',dict(queue_id=todo,runtime='fixture',prompt='deferred one'))['invocation_id']
            second=invoke('queue_add',dict(queue_id=todo,runtime='fixture',prompt='deferred two'))['invocation_id']
            move=dict(source_queue_id=todo,destination_queue_id=queue_id,selection=dict(kind='all'),destination_policy='require_empty')
            invoke('queue_autostart',dict(queue_id=queue_id,on=True))
            moved=invoke('queue_move',move)['queue_change']
            assert moved['kind']=='transferred' and [i['item_id'] for i in moved['items']]==[first,second]
            original_before=invoke('queue_read',dict(queue_id=queue_id,invocation_id=first))['queue_bytes']['bytes']
            # No implicit start or autostart change.
            assert status()['autostart'] and not status()['enabled'] and not status()['active']
            third=invoke('queue_add',dict(queue_id=todo,runtime='fixture',prompt='deferred three'))['invocation_id']
            assert invoke('queue_move',move)['queue_change']==dict(kind='rejected',reason='destination_not_empty')
            assert len(invoke('queue_list',dict(queue_id=todo))['queue']['items'])==1
            assert [i['invocation_id'] for i in status()['items']]==[first,second]
            move['destination_policy']='append'
            assert invoke('queue_move',move)['queue_change']['items'][0]['item_id']==third
            assert [i['invocation_id'] for i in status()['items']]==[first,second,third]
            # Reverse transfer uses the same Queue operation and retains item identity/settings.
            reverse=dict(source_queue_id=queue_id,destination_queue_id=todo,selection=dict(kind='items',item_ids=[first]),destination_policy='require_empty')
            assert invoke('queue_move',reverse)['queue_change']['items'][0]['item_id']==first
            expected=json.loads(bytes(original_before));expected['queue_id']=todo
            actual=invoke('queue_read',dict(queue_id=todo,invocation_id=first))['queue_bytes']['bytes']
            assert json.loads(bytes(actual))==expected
            assert invoke('queue_clear',dict(queue_id=queue_id))['queue_change']['removed_count']==2
            assert status()['autostart'] and not status()['enabled'] and not status()['active']
            invoke('queue_autostart',dict(queue_id=queue_id,on=False))
            assert invoke('queue_clear',dict(queue_id=todo))['queue_change']['removed_count']==1
            metadata=invoke('queue_collections',dict(queue_ids=[queue_id,todo]))['queue_collections']
            assert [c['live_count'] for c in metadata]==[0,0] and metadata[1]['name']=='later'
            with socket.socket(socket.AF_UNIX) as control:
                control.connect(str(host));control.sendall((json.dumps(dict(protocol='mrc-host',version=host_version,request_id=str(uuid.uuid4()),trace_id=str(uuid.uuid4()),command=dict(operation='open_session')))+'\n').encode())
                session_id=json.loads(control.makefile('rb').readline())['reply']['session_id']
            # Dedicated collection: enumerate beyond the preview page through the real model route.
            original = 'Original\nαβ🦀 ' * 100
            ids=[]
            for _ in range(35):
                ids.append(invoke('queue_add',dict(queue_id=pages,runtime='fixture',prompt=original))['invocation_id'])
            page_input=dict(queue_id=pages,limit=13)
            discovered=[]
            while True:
                page=invoke('queue_list',page_input)['queue']
                assert page['pending_count']==35 and not page['enabled'] and not page['active']
                assert len(page['items'])<=13
                discovered.extend(i['invocation_id'] for i in page['items'])
                if not page['more']:break
                page_input['after_number']=page['items'][-1]['position']
            assert discovered==ids
            assert not invoke('queue_list',dict(queue_id=pages,after_number=35))['queue']['more']
            chunks=[];offset=0
            while True:
                b=invoke('queue_read',dict(queue_id=pages,invocation_id=ids[-1],offset=offset,max_bytes=137))['queue_bytes']
                chunks.append(bytes(b['bytes']));offset+=len(b['bytes'])
                if offset==b['total_bytes']:break
            assert json.loads(b''.join(chunks))['invocation']['payload']['input']['prompt']==original
            first=invoke('queue_add',dict(queue_id=queue_id,runtime='fixture',prompt='first'))
            trace=first['invocation_id'];assert first['queue']['pending_count']==1
            invoke('queue_add',dict(queue_id=queue_id,runtime='fixture',prompt='second'))
            invoke('queue_edit',dict(queue_id=queue_id,number=2,prompt='changed'))
            invoke('queue_delete',dict(queue_id=queue_id,number=2))
            assert [i['state'] for i in status()['items']]==['pending','deleted']
            invoke('queue_restore',dict(queue_id=queue_id,number=2))
            assert status()['items'][1]['prompt_prefix']=='changed'
            # Byte reads are complete packages; model attribution and Host control are trusted.
            chunks=[];offset=0
            while True:
                b=invoke('queue_read',dict(queue_id=queue_id,invocation_id=trace,offset=offset,max_bytes=137))['queue_bytes']
                chunks.append(bytes(b['bytes']));offset+=len(b['bytes'])
                if offset==b['total_bytes']:break
            package=json.loads(b''.join(chunks));payload=package['invocation']['payload']
            assert payload['input']['actor']==dict(kind='model',id='queue-test')
            assert 'goal' not in payload['input'].get('selection',{})
            assert 'session_id' not in package and package['queue_id']==queue_id
            assert payload['mailbox']==dict(socket_path=str(host),invocation_id=trace,session_id=None)
            assert not payload.get('output_targets')
            invoke('queue_autostart',dict(queue_id=queue_id,on=True))
            assert status()['queued_active'] is None # enabling does not start idle work
            started=invoke('queue_start',dict(queue_id=queue_id,session_id=session_id))['queue'];assert started['queued_active']==trace
            invoke('queue_autostart',dict(queue_id=queue_id,on=False))
            invoke('queue_edit',dict(queue_id=queue_id,number=1,prompt='unsafe'),ok=False)
            invoke('queue_stop',dict(queue_id=queue_id))
            deadline=time.monotonic()+8
            while status()['queued_active']:
                assert time.monotonic()<deadline;time.sleep(.04)
            assert (d/'steering.json').exists()
            assert json.loads((d/(trace+'.json')).read_text())['mailbox']['session_id']==session_id
            stopped=status();assert not stopped['autostart'];assert stopped['items'][0]['state']=='interrupted'
            assert stopped['pending_count']==1
            # The child settling and its owning drain settling are separate facts.
            deadline=time.monotonic()+5
            while True:
                with socket.socket(socket.AF_UNIX) as control:
                    control.connect(str(host));control.sendall((json.dumps(dict(protocol='mrc-host',version=host_version,request_id=str(uuid.uuid4()),trace_id=str(uuid.uuid4()),command=dict(operation='unit_status',session_id=session_id)))+'\n').encode())
                    units=json.loads(control.makefile('rb').readline())['reply']
                if units['active'] is None:break
                assert time.monotonic()<deadline,units
                time.sleep(.02)
            # start takes the existing Host recovery path, not a tool-specific replay.
            restarted=invoke('queue_start',dict(queue_id=queue_id,session_id=session_id))['queue'];new=restarted['queued_active'];assert new and new!=trace
            deadline=time.monotonic()+5
            while not (d/(new+'.json')).exists():
                assert time.monotonic()<deadline;time.sleep(.02)
            recovered=json.loads((d/(new+'.json')).read_text())
            assert recovered['mailbox']['session_id']==session_id
            assert recovered['input']['submission']['previous_trace_id']==trace
            assert trace in recovered['input']['prompt'];assert not restarted['autostart']
            invoke('queue_stop',dict(queue_id=queue_id))
            print('PASS: all 14 Queue tools through real Gate/Host; named metadata/revision guards, move/append in both directions, clear, identity/settings preservation, 35-item pagination/full reads, editing/deletion/restore, start/autostart, steering stop and recovery references')
        except BaseException:
            for log in logs:
                print(log.name+':\n'+Path(log.name).read_text()[-16000:],file=sys.stderr)
            raise
        finally:
            for p in reversed(procs):
                if p.poll() is None:p.terminate()
                try:p.wait(timeout=10)
                except subprocess.TimeoutExpired:p.kill();p.wait(timeout=5)
            for f in logs:f.close()

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--bins',type=Path,required=True);run(p.parse_args().bins.resolve())
