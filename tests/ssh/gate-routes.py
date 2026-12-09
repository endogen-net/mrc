#!/usr/bin/env python3
"""Isolated Gate/Submit callback provisioning test; optionally uses real SSH.
Owns only a temporary Gate and generated remote namespaces. No provider or profile effects.
"""
import argparse
import base64
import concurrent.futures
import json
import pathlib
import shlex
import socket
import subprocess
import tempfile
import time

TRACE = '550e8400-e29b-41d4-a716-446655440000'
ROOT = pathlib.Path(__file__).resolve().parents[2]


def exchange(path, request):
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(65)
        sock.connect(str(path))
        sock.sendall((json.dumps(request)+'\n').encode())
        with sock.makefile('rb') as reader:
            return json.loads(reader.readline())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--gate', required=True, type=pathlib.Path)
    parser.add_argument('--submit', required=True, type=pathlib.Path)
    parser.add_argument('--ssh-config', type=pathlib.Path)
    parser.add_argument('--destination')
    args = parser.parse_args()
    assert bool(args.ssh_config) == bool(args.destination)
    connection = None if not args.destination else dict(ssh_binary='/usr/bin/ssh', config_file=str(args.ssh_config.resolve()), destination=args.destination)
    ssh = [] if not connection else ['/usr/bin/ssh', '-F', connection['config_file'], '-oBatchMode=yes', '-oStrictHostKeyChecking=yes', '-T', connection['destination']]
    def remote(command, data=None):
        return subprocess.run(ssh+[command], input=data, capture_output=True, check=True, timeout=25)
    with tempfile.TemporaryDirectory(prefix='mrc-gt-') as tmp:
        directory = pathlib.Path(tmp)
        callback, control = directory/'callback', directory/'control'
        target = directory/'target.py'
        target.write_text('import sys,json\nr=json.loads(sys.stdin.readline()); print(json.dumps({"echo":r["input"]}),flush=True)\n')
        endpoint = dict(command='/usr/bin/python3', args=[str(target)], cwd=None)
        config = dict(socket_path=str(callback), control_socket_path=str(control), targets={'echo': endpoint}, max_connections=16, max_timeout_seconds=30)
        config_path = directory/'gate.json'
        config_path.write_text(json.dumps(config))
        with open(directory/'gate.log', 'wb') as log:
            daemon = subprocess.Popen([str(args.gate.resolve()), 'serve', '--config', str(config_path)], stdout=log, stderr=log)
            def ctl(command, identifier='test'):
                return exchange(control, dict(protocol='mrc-gate-control', version=1, id=identifier, command=command))['result']
            try:
                deadline=time.monotonic()+10
                while not control.exists():
                    assert daemon.poll() is None and time.monotonic()<deadline, (directory/'gate.log').read_text()
                    time.sleep(.02)
                ensure=dict(type='ensure', connection=connection, targets=['echo'])
                # Concurrent preparation callers share a live owned export, not stale path files.
                with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
                    routes=list(pool.map(lambda i: ctl(ensure, 'ensure-'+str(i)), range(3)))
                assert all(r==routes[0] for r in routes) and routes[0]['type']=='ready',routes
                route=routes[0]
                path=route['socket_path']
                assert (path!=str(callback)) == bool(connection)
                assert ctl(dict(ensure, targets=['not-registered']))==dict(type='error',code='unknown_target',effects_uncertain=False)
                sink=directory/'sink.py'
                sink.write_text('import json,sys; print(json.dumps(json.loads(sys.stdin.readline())))\n')
                runtime=json.loads((ROOT/'tests/components/setup/fixtures/runtime.json').read_text())
                runtime.update(context=None,recording=None,launch_cwd=None,account='test-account',run_endpoint=dict(command='/usr/bin/python3',args=[str(sink)]))
                runtime['execution']['gate']=dict(control_socket_path=str(control),targets=['echo'])
                runtime['execution']['runtime']={'gate_sockets':{}}
                if connection:
                    runtime['execution']['execute_endpoint']=dict(command='/unused-remote-execute',args=['invoke'],ssh=connection)
                else:
                    runtime['execution']['execute_endpoint']=dict(command='/unused-local-execute',args=['invoke'])
                unused=dict(command='/unused',args=[])
                request=dict(protocol='mrc-component',version=1,trace_id=TRACE,operation='run',
                             input=dict(selection=dict(type='standalone'),runtime=dict(type='snapshot',definition=runtime),prompt='test'),
                             config=dict(setup_endpoint=unused,auth_endpoint=unused,consolidate_endpoint=unused))
                result=subprocess.run([str(args.submit.resolve()),'invoke'],input=(json.dumps(request)+'\n').encode(),capture_output=True,timeout=75)
                assert result.returncode==0,result.stderr.decode()
                prepared=json.loads(result.stdout)
                assert prepared['config']['runtime']['gate_sockets']=={'echo':path}
                assert 'gate' not in prepared['config'] and 'gate_socket' not in prepared
                call=dict(protocol='mrc-runtime-gate',version=1,id='callback',target='echo',timeout_seconds=10,
                          request=dict(protocol='mrc-component',version=1,trace_id=TRACE,operation='echo',input={'test':True},config={}))
                def invoke(i):
                    request=dict(call,id='callback-'+str(i))
                    if connection:
                        script='import json,socket,sys; p,r=json.load(sys.stdin); s=socket.socket(socket.AF_UNIX); s.settimeout(15); s.connect(p); s.sendall((json.dumps(r)+"\\n").encode()); print(s.makefile("rb").readline().decode(),end="")'
                        reply=json.loads(remote('python3 -c '+shlex.quote(script),json.dumps([path,request]).encode()).stdout)
                    else:
                        reply=exchange(path,request)
                    assert reply['id']==request['id'] and reply['failure'] is None,reply
                    assert json.loads(base64.b64decode(reply['stdout_base64']))=={'echo':{'test':True}}
                with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
                    list(pool.map(invoke,range(3)))
                # Callback socket cannot accept provisioning operations.
                with socket.socket(socket.AF_UNIX) as sock:
                    sock.settimeout(5);sock.connect(str(callback))
                    sock.sendall((json.dumps(dict(protocol='mrc-gate-control',version=1,id='misdirected',command=ensure))+'\n').encode())
                    assert sock.recv(1)==b''
                # A rejection prevents Submit's transfer rather than inventing a socket mapping.
                runtime['execution']['gate']['targets']=['not-registered']
                rejected=subprocess.run([str(args.submit.resolve()),'invoke'],input=(json.dumps(request)+'\n').encode(),capture_output=True,timeout=20)
                assert rejected.returncode!=0 and not rejected.stdout
                if connection:
                    export_id=route['export_id']
                    assert ctl(dict(type='release',export_id=export_id))==dict(type='released')
                    remote('test ! -e '+shlex.quote(str(pathlib.PurePosixPath(path).parent)))
                    # Reprovisioning after explicit release gets a fresh namespace.
                    again=ctl(ensure)
                    assert again['type']=='ready' and again['socket_path']!=path
                    cleanup_directory=str(pathlib.PurePosixPath(again['socket_path']).parent)
                    # A terminated owned SSH master is not silently replaced on ensure.
                    master=directory/again['export_id']
                    stopped=subprocess.run(['/usr/bin/ssh','-F',connection['config_file'],'-S',str(master),'-O','exit',connection['destination']],capture_output=True,timeout=10)
                    assert stopped.returncode==0,stopped.stderr
                    deadline=time.monotonic()+5
                    while master.exists() and time.monotonic()<deadline:
                        time.sleep(.02)
                    lost=ctl(ensure)
                    assert lost==dict(type='error',code='export_lost',effects_uncertain=True),lost
                    released=ctl(dict(type='release',export_id=again['export_id']))
                    # If the master had not settled yet, forced shutdown must report
                    # the missing graceful acknowledgement instead of inventing it.
                    assert released in [dict(type='released'),dict(type='error',code='export_cleanup_failed',effects_uncertain=True)],released
                    remote('test ! -e '+shlex.quote(cleanup_directory))
                daemon.terminate()
                assert daemon.wait(timeout=40)==0,(directory/'gate.log').read_text()
                assert not callback.exists() and not control.exists()
                if connection:
                    remote('test ! -e '+shlex.quote(cleanup_directory))
                print('PASS Gate/Submit '+('real SSH' if connection else 'local')+': concurrent reuse, prepared routes, callbacks, control isolation, rejection, and cleanup')
            finally:
                if daemon.poll() is None:
                    daemon.terminate()
                    daemon.wait(timeout=60)


if __name__=='__main__':
    main()
