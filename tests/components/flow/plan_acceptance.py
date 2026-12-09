#!/usr/bin/env python3
"""Private real Host/Broker/Gate acceptance; deterministic Submit/Run fixture, no provider.
Build flow, host, broker, runtime-gate, execute (including mrc-runtime-invoke) into --bins first.
"""
import argparse,json,os,socket,subprocess,tempfile,time,uuid,threading,fcntl,sqlite3
from pathlib import Path

def run(bins):
    for name in ('mrc-flow','mrcd','mrc-broker','mrc-runtime-gate','mrc-execute','mrc-runtime-invoke'):
        assert (bins/name).is_file(),f'build required test executable: {bins/name}'
    with tempfile.TemporaryDirectory(prefix='mrc-flow-test-') as tmp:
        d=Path(tmp);procs=[];logs=[]
        env={k:v for k,v in os.environ.items() if not k.startswith(('MRC_ERROR_','MRC_EMERGENCY_'))}
        env["PATH"]=str(bins)+os.pathsep+env.get("PATH","")
        host_version=json.loads(subprocess.check_output([str(bins/"mrcd"),"describe","--json"],env=env))["version"]
        env.update(XDG_STATE_HOME=str(d/'state'),XDG_CONFIG_HOME=str(d/'config'),HOME=str(d),FLOW_FIXTURE=str(d))
        def launch(args,path):
            f=open(d/f'log-{len(logs)}','w+b');logs.append(f)
            p=subprocess.Popen(list(map(str,args)),stdout=f,stderr=f,env=env);procs.append(p)
            until=time.monotonic()+10
            while not path.exists():
                assert p.poll() is None,Path(f.name).read_text();assert time.monotonic()<until;time.sleep(.01)
            return p
        def rpc(command,trace=None):
            if command["operation"] in {"queue_create","queue_collections","queue_read","queue_delete","queue_contains_origin"}:
                command=dict(operation="queue_data",command=command)
            with socket.socket(socket.AF_UNIX) as s:
                s.settimeout(5);s.connect(str(host));s.sendall((json.dumps(dict(protocol='mrc-host',version=host_version,request_id=str(uuid.uuid4()),trace_id=trace or str(uuid.uuid4()),command=command))+'\n').encode())
                reply=json.loads(s.makefile('rb').readline())['reply']
                return reply['result'] if reply['type']=='queue_data' else reply
        def control(op,inp,ok=True,model=True):
            binding=dict(runtime_gate=dict(adapter_binary=str(bins/'mrc-runtime-invoke'),socket_path=str(gate)),flow=config) if model else config
            q=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),request_id=str(uuid.uuid4()),operation=op,input=inp,config=binding)
            p=subprocess.run([str(bins/'mrc-flow'),'invoke'],input=(json.dumps(q)+'\n').encode(),capture_output=True,timeout=25,env=env)
            assert (p.returncode==0)==ok,(op,p.returncode,p.stderr.decode(),p.stdout.decode())
            return json.loads(p.stdout)['result'] if p.stdout else None
        def wait(predicate):
            end=time.monotonic()+18
            while True:
                value=predicate()
                if value:return value
                assert time.monotonic()<end,'fixture deadline';time.sleep(.04)
        host=d/'host.sock';gate=d/'gate.sock';broker=d/'receivers'/'control.sock'
        fake=d/'submit.py'
        fake.write_text('''#!/usr/bin/env python3
import json,os,socket,sys,time,uuid
from pathlib import Path
p=json.loads(sys.stdin.readline());d=Path(os.environ['FLOW_FIXTURE']);i=p['input'];text=i['prompt']
assert i['actor']==dict(kind='model',id='flow-model')
assert i['overrides']['model']=='step-explicit-model'
phase='prepare' if text.startswith('Prepare supporting material') else 'implement'
origin=i['submission']['path']['flow']
assert origin['phase']==('preparation' if phase=='prepare' else 'implementation')
uuid.UUID(origin['flow_id']);uuid.UUID(origin['item_id'])
name='two' if 'step-two' in text else 'bad' if 'bad-preparation' in text else 'decision' if 'decision-task' in text else 'pause' if 'pause-step' in text else 'one'
with (d/'calls.jsonl').open('a') as f:f.write(json.dumps(dict(phase=phase,name=name,trace=p['trace_id'],prompt=text))+'\\n')
if 'failed-implementation' in text and phase=='implement':sys.exit(1)
if name=='pause' and phase=='implement':
 (d/'pause-active').touch()
 while not (d/'release').exists():time.sleep(.02)
if phase=='prepare':
 assert i['overrides']['output_format']['type']=='json_schema'
 assert 'Work READ ONLY' in text and 'Do not edit project files' in text
 answer=json.dumps(dict(outcome='decision_required' if name=='decision' else 'ready',material='support-ref: src/example.rs::entry; facts and constraints' if name!='decision' else 'Choose the intended public API; reference docs/example.md'))
 if name=='bad':answer='{"outcome":"ready","material":""}'
else:
 assert 'support-ref: src/example.rs::entry; facts and constraints' in text
 assert 'preparation activity/State trace' in text
 assert i['overrides'].get('output_format') is None
 answer='implementation finished'
product=dict(protocol='mrc-component',version=1,trace_id=p['trace_id'],request_id=p['request_id'],result=dict(result_complete=True,run_id=uuid.uuid4().hex,texts=[answer],turns=1,tool_calls_completed=0))
assert p['result_delivery']=='stdout'
print(json.dumps(product),flush=True)
''');fake.chmod(0o700)
        ep=dict(command='/bin/false',args=['invoke']);submit=dict(command=str(fake),args=['invoke'])
        runtime=dict(host_socket_path=str(host),broker_socket_path=str(broker),submit_endpoint=submit,submission=dict(setup_endpoint=ep,auth_endpoint=ep,consolidate_endpoint=ep),runtime_directory=str(d),actor_id='flow-model',timeout_seconds=2)
        config=dict(database_path=str(d/'flows.sqlite'),worker_endpoint=dict(command=str(bins/'mrc-flow'),args=['invoke']),runtime=runtime)
        def add(prompt):
            trace=str(uuid.uuid4())
            payload=dict(protocol='mrc-component',version=1,trace_id=trace,operation='run',input=dict(actor=dict(kind='user'),selection=dict(type='scoped',scope_id='scope',instructions='',paths=[]),runtime=dict(type='profile',directory=str(d),name='default',expected_revision=None),prompt=prompt,overrides=dict(model='step-explicit-model')),config=runtime['submission'])
            reply=rpc(dict(operation='queue_append',submission=dict(queue_id=queue_id,text=prompt,mailbox=False,invocation=dict(endpoint=submit,cwd=None,payload=payload))),trace)
            assert reply['type']=='queue',reply
            return trace
        def state(ref):return control('flow_status',ref,model=False)
        def queue():return rpc(dict(operation='queue_status',queue_id=queue_id))['status']
        def cleared(ref):
            return all(p['id']!=ref['id'] for p in control('flow_list',dict(queue_id=queue_id))['plans'])
        try:
            launch([bins/'mrcd','--socket',host,'--queue-database',d/'queue.sqlite'],host)
            launch([bins/'mrc-broker','--directory',d/'receivers'],broker)
            gatefile=d/'gate.json';gatefile.write_text(json.dumps(dict(socket_path=str(gate),targets=dict(flow=dict(command=str(bins/'mrc-flow'),args=['invoke'],cwd=None)),max_connections=16,max_timeout_seconds=300)))
            launch([bins/'mrc-runtime-gate','serve','--config',gatefile],gate)
            queue_id=rpc(dict(operation='queue_create'))['queue_id']
            session_id=rpc(dict(operation='open_session'))['session_id']
            # Tools discovery has no configuration/store requirement.
            q=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),operation='describe_tools',input={},config={})
            desc=subprocess.run([str(bins/'mrc-flow'),'invoke'],input=(json.dumps(q)+'\n').encode(),capture_output=True,check=True,env=env)
            tools=json.loads(desc.stdout)['result']['tools'];assert len(tools)==7 and all(t['runtime_target']=='flow' for t in tools)
            one,two=add('step-one'),add('step-two')
            p=control('flow_create',dict(queue_id=queue_id,session_id=session_id,steps=[dict(item_id=one),dict(item_id=two)]))
            ref=dict(id=p['id']);assert p['queue_id']==queue_id and p['session_id']==session_id
            assert len(control('flow_list',{})['plans'])==1
            assert not control('flow_list',dict(queue_id='other-queue'))['plans']
            assert p['paused'] and queue()['items'][0]['state']=='reserved'
            # Ordinary Queue start cannot drain Flow's reserved plan.
            rpc(dict(operation='queue_start',queue_id=queue_id,session_id=session_id));assert not (d/'calls.jsonl').exists()
            # A Flow launched by an active same-Session interaction is accepted,
            # but its worker must wait until that interaction settles.
            launching=str(uuid.uuid4());release=d/'launching-release'
            payload=dict(protocol='mrc-component',version=1,trace_id=launching,operation='run',input={},config={})
            reply=rpc(dict(operation='submit',session_id=session_id,mailbox=True,required_registrations=[],invocation=dict(endpoint=dict(command='/bin/sh',args=['-c',f"cat >/dev/null; while [ ! -f '{release}' ]; do sleep 0.01; done"]),cwd=None,payload=payload)),launching)
            assert reply['type']=='submitted',reply
            started=control('flow_start',ref)
            assert rpc(dict(operation='inspect',invocation_id=started['worker']))['activity']['state']=='waiting'
            assert not (d/'calls.jsonl').exists()
            # The blocking shell owns no live Run interface. Its mailbox is empty.
            mailbox=rpc(dict(operation='mailbox_inspect',invocation_id=launching))
            assert mailbox['type']=='mailbox' and not mailbox['pending']
            release.touch()
            wait(lambda:cleared(ref))
            assert control('flow_status',ref,ok=False)['result_complete'] is False
            calls=[json.loads(l) for l in (d/'calls.jsonl').read_text().splitlines()]
            assert [(c['name'],c['phase']) for c in calls]==[('one','prepare'),('one','implement'),('two','prepare'),('two','implement')],calls
            assert not queue()['items'];assert not queue()['autostart']
            # Exercise actual Execute discovery, trusted binding injection and call delivery too.
            execute=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),operation='execute',input=dict(calls=[dict(id='flow-list-check',name='flow_list',arguments=dict(queue_id=queue_id))]),config=dict(paths=[str(bins/'mrc-flow')],capture=False,timeout_seconds=20,tool_config={str(bins/'mrc-flow'):dict(flow=config)},runtime=dict(gate_sockets=dict(flow=str(gate)))))
            observed=subprocess.run([str(bins/'mrc-execute'),'invoke'],input=(json.dumps(execute)+'\n').encode(),capture_output=True,env=env,timeout=30)
            assert observed.returncode==0,(observed.stderr.decode(),observed.stdout.decode())
            result=json.loads(observed.stdout)['result'];assert result['result_complete'],result
            assert result['batch']['results'][0]['status']=='completed',result

            # Pause while implementation runs: it settles, but completion is not acknowledged until continue.
            item=add('pause-step');p=control('flow_create',dict(queue_id=queue_id,session_id=session_id,steps=[dict(item_id=item)]))
            ref=dict(id=p['id']);control('flow_start',ref);wait(lambda:(d/'pause-active').exists());control('flow_pause',ref)
            current=queue()['items'][0];assert current['state']=='reserved current'
            assert rpc(dict(operation='queue_delete',queue_id=queue_id,number=current['position']))['type']=='error'
            (d/'release').touch()
            wait(lambda:rpc(dict(operation='inspect',invocation_id=state(ref)['worker']))['activity']['state']=='exited')
            paused=state(ref);assert paused['paused'] and paused['phase']=='complete_step' and not paused['blocked'],paused
            assert sum(json.loads(l)['name']=='pause' for l in (d/'calls.jsonl').read_text().splitlines())==2
            control('flow_continue',ref);wait(lambda:cleared(ref))
            # Worker interruption does not cancel or replay the dispatched model interaction.
            (d/'release').unlink();(d/'pause-active').unlink()
            item=add('pause-step restart');p=control('flow_create',dict(queue_id=queue_id,session_id=session_id,steps=[dict(item_id=item)]))
            restart_ref=dict(id=p['id']);control('flow_start',restart_ref);wait(lambda:(d/'pause-active').exists())
            old=state(restart_ref);old_worker=old['worker'];old_handle=old['job']['trace']
            rpc(dict(operation='cancel',invocation_id=old_worker))
            wait(lambda:rpc(dict(operation='inspect',invocation_id=old_worker))['activity']['state']=='exited')
            stopped=state(restart_ref);assert stopped['paused'] and not stopped['blocked'] and stopped['job']['trace']==old_handle,stopped
            # Paused attempts may now be explicitly reset, but ordinary continuation
            # still observes the retained child instead of replaying it.
            assert stopped['recovery']=='ready',stopped
            assert state(restart_ref)['job']['trace']==old_handle
            control('flow_continue',restart_ref);(d/'release').touch();wait(lambda:cleared(restart_ref))
            calls=[json.loads(l) for l in (d/'calls.jsonl').read_text().splitlines()]
            assert sum(c['phase']=='implement' and 'pause-step restart' in c['prompt'] for c in calls)==1
            # An explicit user decision stops before implementation and preserves material.
            item=add('decision-task');p=control('flow_create',dict(queue_id=queue_id,session_id=session_id,steps=[dict(item_id=item)]))
            decision_ref=dict(id=p['id']);control('flow_start',decision_ref)
            decision=wait(lambda:(s if (s:=state(decision_ref))['blocked'] else None))
            wait(lambda:rpc(dict(operation='inspect',invocation_id=decision['worker']))['activity']['state']=='exited')
            assert decision['paused'] and decision['phase']=='prepare' and not decision['finished']
            assert decision['preparation']['preparation']['outcome']=='decision_required'
            assert 'Choose the intended public API' in decision['preparation']['preparation']['material']
            assert sum(json.loads(l)['name']=='decision' for l in (d/'calls.jsonl').read_text().splitlines())==1
            control('flow_continue',decision_ref,ok=False)
            # Malformed preparation never executes or consumes the Queue item.
            item=add('bad-preparation');p=control('flow_create',dict(queue_id=queue_id,session_id=session_id,steps=[dict(item_id=item)]))
            ref=dict(id=p['id']);control('flow_start',ref)
            blocked=wait(lambda:(s if (s:=state(ref))['blocked'] else None))
            assert blocked['phase']=='prepare' and blocked['job']['trace'] and not blocked['finished'],blocked
            assert all(i['state']=='reserved current' for i in queue()['items'])
            control('flow_continue',ref,ok=False)
            # Recovery is a Gate-exposed preparation operation, not a start.
            wait(lambda:rpc(dict(operation='inspect',invocation_id=blocked['worker']))['activity']['state']=='exited')
            recover=dict(**ref,expected_worker=blocked['worker'])
            count=len((d/'calls.jsonl').read_text().splitlines());before_queue=queue()
            control('flow_recover',dict(**ref,expected_worker=str(uuid.uuid4())),ok=False)
            # The local worker lock is the only live-execution guard.
            lock_path=Path(config['database_path']).with_suffix(f".{ref['id']}.worker")
            with lock_path.open('a') as lock:
                fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
                control('flow_recover',recover,ok=False)
            assert state(ref)==blocked
            # Missing historical Host/Broker records cannot prevent a local reset.
            runtime['host_socket_path']=str(d/'missing-host.sock')
            runtime['broker_socket_path']=str(d/'missing-broker.sock')
            try:recovered=control('flow_recover',recover)
            finally:
                runtime['host_socket_path']=str(host)
                runtime['broker_socket_path']=str(broker)
            assert recovered['paused'] and recovered['blocked'] is None and recovered['worker'] is None and recovered['job'] is None
            assert recovered['phase']=='prepare' and recovered['index']==0 and not recovered['finished']
            assert recovered['last_implementation']==blocked['last_implementation'] and recovered['preparation']==blocked['preparation']
            attempt=recovered['recovered_attempts'][0]
            assert attempt['job']==blocked['job'] and attempt['blocked']==blocked['blocked'] and attempt['report_refs']==blocked['report_refs']
            assert control('flow_recover',recover)==recovered
            assert len((d/'calls.jsonl').read_text().splitlines())==count and queue()==before_queue
            # Failed implementation with multiple reserved items: none is consumed or recreated.
            items=[add('failed-implementation'),add('remaining-step')]
            p=control('flow_create',dict(queue_id=queue_id,session_id=session_id,steps=[dict(item_id=i) for i in items]))
            failed_ref=dict(id=p['id']);control('flow_start',failed_ref)
            failed=wait(lambda:(s if (s:=state(failed_ref))['blocked'] else None))
            wait(lambda:rpc(dict(operation='inspect',invocation_id=failed['worker']))['activity']['state']=='exited')
            count=len((d/'calls.jsonl').read_text().splitlines());before_queue=queue()
            prepared=control('flow_recover',dict(**failed_ref,expected_worker=failed['worker']))
            assert prepared['phase']=='implement' and prepared['paused'] and prepared['steps']==failed['steps']
            assert prepared['index']==0 and not prepared['finished'] and not prepared['blocked']
            assert queue()==before_queue and len((d/'calls.jsonl').read_text().splitlines())==count
            # A stale recovery generation cannot affect a later worker.
            control('flow_start',failed_ref)
            second=wait(lambda:(s if (s:=state(failed_ref))['blocked'] else None))
            wait(lambda:rpc(dict(operation='inspect',invocation_id=second['worker']))['activity']['state']=='exited')
            control('flow_recover',dict(**failed_ref,expected_worker=failed['worker']),ok=False)
            assert state(failed_ref)==second
            # Lost worker-admission acknowledgement is retained and never retried.
            item=add('uncertain launch');p=control('flow_create',dict(queue_id=queue_id,session_id=session_id,steps=[dict(item_id=item)]))
            uncertain_ref=dict(id=p['id']);lost=d/'lost.sock'
            listener=socket.socket(socket.AF_UNIX);listener.bind(str(lost));listener.listen();listener.settimeout(5);received=[]
            def lose_ack():
                connection,_=listener.accept()
                with connection:received.append(json.loads(connection.makefile('rb').readline()))
            t=threading.Thread(target=lose_ack);t.start()
            runtime['host_socket_path']=str(lost)
            try:control('flow_start',uncertain_ref,ok=False)
            finally:runtime['host_socket_path']=str(host)
            t.join(timeout=5);assert not t.is_alive() and len(received)==1
            assert received[0]['command']['operation']=='submit_unit'
            failed=state(uncertain_ref);assert failed['launch_pending'] and failed['blocked'],failed
            control('flow_continue',uncertain_ref,ok=False)
            reset=control('flow_recover',dict(**uncertain_ref,expected_worker=failed['worker']))
            assert reset['paused'] and not reset['blocked'] and not reset['launch_pending'] and reset['worker'] is None
            assert reset['recovered_attempts'][0]['worker']==failed['worker']
            listener.settimeout(.2)
            try:listener.accept();raise AssertionError('unexpected admission replay')
            except socket.timeout:pass
            listener.close()
            # Restart never replays an active unit or dispatches waiting work.
            old=str(uuid.uuid4());following=str(uuid.uuid4());restart_gate=d/'restart-release';entered=d/'restart-entered';ended=d/'restart-ended';after=d/'restart-after'
            restart_session=rpc(dict(operation='open_session'))['session_id']
            for tid,script in [(old,f"cat >/dev/null; touch '{entered}'; while [ ! -f '{restart_gate}' ]; do sleep 0.01; done; touch '{ended}'"),(following,f"cat >/dev/null; touch '{after}'")]:
                payload=dict(protocol='mrc-component',version=1,trace_id=tid,operation='run',input={},config={})
                assert rpc(dict(operation='submit',session_id=restart_session,mailbox=True,required_registrations=[],invocation=dict(endpoint=dict(command='/bin/sh',args=['-c',script]),cwd=None,payload=payload)),tid)['type']=='submitted'
            wait(entered.exists);assert not after.exists()
            procs[0].kill();procs[0].wait(timeout=5)
            host.unlink(missing_ok=True)
            launch([bins/'mrcd','--socket',host,'--queue-database',d/'queue.sqlite'],host)
            status=rpc(dict(operation='unit_status',session_id=restart_session))
            assert status['active']==old and status['waiting']==[following] and status['interruption'],status
            assert rpc(dict(operation='inspect',invocation_id=old))['activity']['state']=='interrupted'
            time.sleep(.1);assert not after.exists()
            # Explicitly let the orphaned private shell settle; missing Host facts
            # alone are not evidence that it stopped.
            restart_gate.touch();wait(ended.exists)
            stale=rpc(dict(operation='resolve_interruption',session_id=restart_session,expected_interruption=str(uuid.uuid4())))
            assert stale['type']=='error'
            resolved=rpc(dict(operation='resolve_interruption',session_id=restart_session,expected_interruption=status['interruption']))
            assert resolved['interruption'] is None,resolved
            wait(after.exists)
            page=control('flow_list',dict(queue_id=queue_id,after_id=None))
            assert {p['id'] for p in page['plans']}=={r['id'] for r in (decision_ref,ref,failed_ref,uncertain_ref)},page
            print('PASS: real Gate/Host/Broker; sequential prepare/execute without verifier; durable referenced material; explicit decision stop; preserved selections/model attribution; existing Queue exclusion; pause/continue; worker interruption without replay; strict preparation rejection; explicit paused recovery without submission; stale/live-worker reset refusal; recovery without Host/Broker; explicit lost-ack reset without replay')
        except Exception:
            if 'ref' in locals():print('Flow status:',state(ref),flush=True)
            for path in sorted(d.glob('log-*')):print(path.name,path.read_text(errors='replace'),flush=True)
            if (d/'calls.jsonl').exists():print((d/'calls.jsonl').read_text(),flush=True)
            raise
        finally:
            (d/'restart-release').touch()
            for p in reversed(procs):
                if p.poll() is None:p.terminate()
                try:p.wait(timeout=8)
                except subprocess.TimeoutExpired:p.kill();p.wait(timeout=5)
            for f in logs:f.close()

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--bins',type=Path,required=True);run(p.parse_args().bins.resolve())
