#!/usr/bin/env python3
"""Private cron → real Host Queue and model → Execute adapter → real Gate tests.
No installed services, provider, user configuration, or operational databases.
Build cron, Host, Gate and Execute into --bins before running.
"""
import argparse,json,os,socket,subprocess,tempfile,time,uuid,threading
from pathlib import Path


def run(bins):
    with tempfile.TemporaryDirectory(prefix='mrc-cron-test-') as tmp:
        d=Path(tmp)
        env={k:v for k,v in os.environ.items() if not k.startswith(('MRC_ERROR_','MRC_EMERGENCY_'))}
        env["PATH"]=str(bins)+os.pathsep+env.get("PATH","")
        host_version=json.loads(subprocess.check_output([str(bins/"mrcd"),"describe","--json"],env=env))["version"]
        env.update(XDG_STATE_HOME=str(d/'state'),XDG_CONFIG_HOME=str(d/'config'),HOME=str(d))
        procs=[];logs=[]
        def launch(args,path):
            log=open(d/f'log-{len(logs)}','w+b');logs.append(log)
            p=subprocess.Popen(list(map(str,args)),stdout=log,stderr=log,env=env);procs.append(p)
            deadline=time.monotonic()+8
            while True:
                assert p.poll() is None,Path(log.name).read_text()
                assert time.monotonic()<deadline
                if path.exists():
                    try:
                        with socket.socket(socket.AF_UNIX) as probe:probe.connect(str(path))
                        break
                    except (ConnectionRefusedError,FileNotFoundError):pass
                time.sleep(.01)
            return p
        def stop(p,crash=False):
            (p.kill if crash else p.terminate)();p.wait(timeout=8)
        def host_rpc(command):
            if command["operation"] in {"queue_create","queue_collections","queue_read","queue_delete","queue_contains_origin"}:
                command=dict(operation="queue_data",command=command)
            with socket.socket(socket.AF_UNIX) as s:
                s.settimeout(3);s.connect(str(host));s.sendall((json.dumps(dict(protocol='mrc-host',version=host_version,request_id=str(uuid.uuid4()),trace_id=str(uuid.uuid4()),command=command))+'\n').encode())
                reply=json.loads(s.makefile('rb').readline())['reply']
                return reply['result'] if reply['type']=='queue_data' else reply
        def status(queue=None):return host_rpc(dict(operation='queue_status',queue_id=queue or queue_id))['status']
        def package(trace):
            reply=host_rpc(dict(operation='queue_read',queue_id=queue_id,invocation_id=trace,offset=0,max_bytes=65536))
            assert len(reply['bytes'])==reply['total_bytes'];return json.loads(bytes(reply['bytes']))
        def manage(command,ok=True,model=True):
            request=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),request_id=str(uuid.uuid4()),operation='cron_manage',input=command,
                config=dict(runtime_gate=dict(adapter_binary=str(bins/'mrc-runtime-invoke'),socket_path=str(gate)),cron=dict(socket_path=str(cron))))
            if not model:request['config']=dict(socket_path=str(cron))
            p=subprocess.run([str(bins/'mrc-cron'),'invoke'],input=(json.dumps(request)+'\n').encode(),capture_output=True,env=env,timeout=15)
            assert (p.returncode==0)==ok,(p.returncode,p.stderr.decode(),p.stdout.decode())
            return json.loads(p.stdout)['result']
        def cmd(op,**inp):return dict(operation=op,input=inp)
        def add(schedule=None,skip=True,queue=None):
            spec=dict(queue_id=queue or queue_id,submission=dict(runtime='default',scope_id='scope',prompt='same prompt'),schedule=schedule or dict(type='manual'),enabled=True,skip_if_queued=skip)
            return manage(dict(operation='add',input=spec))['entry']
        host=d/'host.sock';gate=d/'gate.sock';cron=d/'cron.sock'
        ep=dict(command='/bin/false',args=['invoke'])
        runtime=dict(host_socket_path=str(host),broker_socket_path=str(d/'unused-broker.sock'),submit_endpoint=ep,
            submission=dict(setup_endpoint=ep,auth_endpoint=ep,consolidate_endpoint=ep),runtime_directory=str(d),
            actor_id='cron-original-model',timeout_seconds=1)
        config=dict(socket_path=str(cron),database_path=str(d/'cron.sqlite'),runtime=runtime)
        configfile=d/'cron.json';configfile.write_text(json.dumps(config))
        try:
            launch([bins/'mrcd','--socket',host,'--queue-database',d/'queue.sqlite'],host)
            queue_id=host_rpc(dict(operation='queue_create'))['queue_id']
            timed_queue=host_rpc(dict(operation='queue_create'))['queue_id']
            gatefile=d/'gate.json';gatefile.write_text(json.dumps(dict(socket_path=str(gate),targets=dict(cron=dict(command=str(bins/'mrc-cron'),args=['invoke'],cwd=None)),max_connections=8,max_timeout_seconds=300)))
            launch([bins/'mrc-runtime-gate','serve','--config',gatefile],gate)
            daemon=launch([bins/'mrc-crond','--config',configfile],cron)
            # Discovery is side-effect free and advertises the protected Gate target.
            discovery=subprocess.run([str(bins/'mrc-cron'),'describe','--json'],capture_output=True,check=True,env=env)
            assert json.loads(discovery.stdout)['contracts'][0]['execution']['requests_per_process']==1
            desc=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),operation='describe_tools',input={},config={})
            p=subprocess.run([str(bins/'mrc-cron'),'invoke'],input=(json.dumps(desc)+'\n').encode(),capture_output=True,check=True,env=env)
            assert json.loads(p.stdout)['result']['tools'][0]['runtime_target']=='cron'
            first=add();id=first['id']
            started=manage(cmd('start',id=id));assert started['disposition']=='enqueued'
            skipped=manage(cmd('start',id=id));assert skipped['disposition']=='skipped'
            assert status()['pending_count']==1 and not status()['autostart'] and not status()['active']
            pkg=package(started['invocation_id']);assert pkg['origin_id']==id
            assert pkg['invocation']['payload']['input']['actor']==dict(kind='model',id='cron-original-model')
            assert 'origin_id' not in pkg['invocation']['payload']['input']
            assert pkg['invocation']['payload']['input']['prompt']=='same prompt'
            # Equal text from a different entry is not a duplicate.
            second=add();manage(cmd('start',id=second['id']));assert status()['pending_count']==2
            host_rpc(dict(operation='queue_delete',queue_id=queue_id,number=1))
            assert manage(cmd('start',id=id))['disposition']=='enqueued'
            # The same ID is preserved through edits; disable dedup explicitly.
            spec=first['spec'];spec['skip_if_queued']=False
            updated=manage(cmd('update',id=id,spec=spec))['entry'];assert updated['id']==id
            manage(cmd('start',id=id));assert status()['pending_count']==3
            assert manage(cmd('read',id=id))['entry']['actor_id']=='cron-original-model'
            assert len(manage(cmd('list',queue_id=queue_id,after_id=None))['entries'])==2
            assert len(manage(cmd('list'))['entries'])==2
            assert not manage(cmd('list',queue_id='other-queue'))['entries']
            manage(cmd('read',id=str(uuid.uuid4())),ok=False)
            # Crash/downtime never catches up. The new daemon waits a full interval.
            interval=add(dict(type='interval',seconds=2),skip=False,queue=timed_queue)
            stop(daemon,crash=True);time.sleep(2.2)
            # Socket can remain after a crash. Startup cleans it only under ownership.
            runtime['actor_id']='changed-daemon-model';configfile.write_text(json.dumps(config))
            daemon=launch([bins/'mrc-crond','--config',configfile],cron)
            time.sleep(.5);assert status(timed_queue)['pending_count']==0
            deadline=time.monotonic()+4
            while status(timed_queue)['pending_count']==0:
                assert time.monotonic()<deadline;time.sleep(.03)
            assert status(timed_queue)['pending_count']==1
            interval['spec']['enabled']=False;manage(cmd('update',id=interval['id'],spec=interval['spec']))
            # Changing daemon identity does not relabel an existing entry.
            receipt=manage(cmd('start',id=id));assert package(receipt['invocation_id'])['invocation']['payload']['input']['actor']['id']=='cron-original-model'
            manage(cmd('delete',id=interval['id']))
            # Human CLI uses the same owner interface.
            p=subprocess.run([str(bins/'mrc-cron'),'--socket',str(cron),'list','--queue-id',queue_id],capture_output=True,env=env,check=True)
            assert len(json.loads(p.stdout)['entries'])==2
            stop(daemon)
            # Lost enqueue ack: exactly one attempt; explicit uncertainty; no retry.
            fake=d/'lost.sock';listener=socket.socket(socket.AF_UNIX);listener.bind(str(fake));listener.listen();listener.settimeout(4)
            received=[]
            def lose_ack():
                connection,_=listener.accept()
                with connection:received.append(json.loads(connection.makefile('rb').readline()))
            worker=threading.Thread(target=lose_ack);worker.start()
            runtime['host_socket_path']=str(fake);configfile.write_text(json.dumps(config))
            daemon=launch([bins/'mrc-crond','--config',configfile],cron)
            failure=manage(cmd('start',id=id),ok=False)
            worker.join(timeout=5);assert not worker.is_alive();assert len(received)==1
            assert failure['type']=='error' and failure['effects_uncertain']
            listener.settimeout(.3)
            try:extra=listener.accept();raise AssertionError('unexpected retry')
            except socket.timeout:pass
            listener.close()
            print('PASS: real Gate/Host CRUD, model attribution, origin dedup, fresh restart interval, no Queue-start side effects, human CLI, and lost-ack no-retry')
        except Exception:
            for f in logs:
                f.flush();print(Path(f.name).read_text(errors="replace"))
            raise
        finally:
            for p in reversed(procs):
                if p.poll() is None:p.terminate()
                try:p.wait(timeout=8)
                except subprocess.TimeoutExpired:p.kill();p.wait(timeout=5)
            for f in logs:f.close()

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--bins',type=Path,required=True);run(p.parse_args().bins.resolve())
