#!/usr/bin/env python3
"""Opt-in real SSH output test. Owns only a temporary Broker and UUID remote namespaces.
No profile edits, installed services, provider calls, or remote binary installation.
"""
import argparse
import json
import pathlib
import shlex
import socket
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--broker', required=True, type=pathlib.Path)
    parser.add_argument('--submit', type=pathlib.Path)
    parser.add_argument('--ssh-config', required=True, type=pathlib.Path)
    parser.add_argument('--destination', required=True)
    args = parser.parse_args()
    connection = dict(ssh_binary='/usr/bin/ssh', config_file=str(args.ssh_config.resolve()), destination=args.destination)
    ssh = ['/usr/bin/ssh', '-F', connection['config_file'], '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes', '-T', args.destination]
    def remote(command, data=None):
        return subprocess.run(ssh + [command], input=data, capture_output=True, check=True, timeout=20)
    with tempfile.TemporaryDirectory(prefix='mrc-br-') as tmp:
        directory = pathlib.Path(tmp)
        log = open(directory / 'broker.log', 'wb')
        broker = subprocess.Popen([str(args.broker.resolve()), '--directory', str(directory)], stdout=log, stderr=log)
        attachments = []
        remote_paths = []
        def control(command, attach=False):
            sock = socket.socket(socket.AF_UNIX)
            sock.settimeout(60)
            sock.connect(str(directory / 'control.sock'))
            sock.sendall((json.dumps(dict(protocol='mrc-broker', version=5, command=command))+'\n').encode())
            reader = sock.makefile('rb')
            reply = json.loads(reader.readline())['reply']
            if attach:
                attachments.append((sock, reader))
                return reply, reader
            reader.close()
            sock.close()
            return reply
        try:
            deadline = time.monotonic()+10
            while not (directory / 'control.sock').exists():
                assert broker.poll() is None and time.monotonic()<deadline
                time.sleep(.02)
            for target_id in ['first', 'second']:
                opened = control(dict(operation='open', target_id=target_id))
                local_path = opened['socket_path']
                _, reader = control(dict(operation='attach', target_id=target_id), True)
                route = dict(operation='route', target_id=target_id, socket_path=local_path, connection=connection)
                if args.submit:
                    # Submit resolves/finalizes output connectivity before transferring to Run.
                    sink = directory / 'sink.py'
                    sink.write_text('import json,sys; print(json.dumps(json.loads(sys.stdin.readline())))\n')
                    runtime = json.loads((pathlib.Path(__file__).parents[2]/'tests/components/setup/fixtures/runtime.json').read_text())
                    runtime.update(context=None, recording=None, launch_cwd=None, account='test-account',
                                   run_endpoint=dict(command='/usr/bin/python3', args=[str(sink)]),
                                   output_locations={'mrc-execute': connection, 'mrc-turn': connection})
                    target = dict(id=target_id, socket_path=local_path, select=dict(kinds=['diagnostic']))
                    unused = dict(command='/unused', args=[])
                    request = dict(protocol='mrc-component', version=1, trace_id='550e8400-e29b-41d4-a716-446655440000',
                                   operation='run', output_targets=[target],
                                   input=dict(selection=dict(type='standalone'), runtime=dict(type='snapshot', definition=runtime),
                                              prompt='test'),
                                   config=dict(output_broker=str(directory/'control.sock'),setup_endpoint=unused,auth_endpoint=unused,consolidate_endpoint=unused))
                    result = subprocess.run([str(args.submit.resolve()),'invoke'], input=(json.dumps(request)+'\n').encode(),capture_output=True,timeout=90)
                    assert result.returncode==0,result.stderr.decode()
                    prepared = json.loads(result.stdout)
                    routed = prepared['output_targets'][0]
                    assert routed['socket_path']==local_path
                    assert routed['producer_sockets']['mrc-turn']==routed['producer_sockets']['mrc-execute']
                    request['config'].pop('output_broker')
                    rejected = subprocess.run([str(args.submit.resolve()),'invoke'],input=(json.dumps(request)+'\n').encode(),capture_output=True,timeout=15)
                    assert rejected.returncode!=0 and not rejected.stdout, 'missing Broker must reject before Run transfer'
                exposed = control(route)
                assert exposed['type']=='exposed', exposed
                assert control(route)==exposed, 'existing live export must be reused'
                path = exposed['socket_path']
                assert path!=local_path and path not in remote_paths
                remote_paths.append(path)
                frame = dict(protocol='mrc-output', version=2, trace_id='550e8400-e29b-41d4-a716-446655440000',
                             timestamp_ms=1, target_id=target_id, component='remote-test', instance_id='one',
                             kind='diagnostic', surface='diagnostic', values={'': {'remote': True}})
                script = 'import sys,json,socket; p,f=json.load(sys.stdin); s=socket.socket(socket.AF_UNIX); s.connect(p); s.sendall((json.dumps(f)+"\\n").encode()); s.close()'
                remote('python3 -c '+shlex.quote(script), json.dumps([path, frame]).encode())
                assert json.loads(reader.readline())==frame
                frame['component']='local-test'
                with socket.socket(socket.AF_UNIX) as producer:
                    producer.connect(local_path)
                    producer.sendall((json.dumps(frame)+'\n').encode())
                assert json.loads(reader.readline())==frame
                wrong = dict(route, socket_path='/not-the-receiver.sock')
                assert control(wrong)['type']=='error'
                assert control(dict(operation='delete',target_id=target_id))['type']=='deleted'
                remote('test ! -e '+shlex.quote(str(pathlib.PurePosixPath(path).parent)))
            broker.terminate()
            assert broker.wait(timeout=15)==0, (directory/'broker.log').read_text()
            print('PASS real SSH (including Submit when selected): Broker-allocated distinct paths, export reuse, local/remote fanout, identity rejection, deletion and remote cleanup')
        finally:
            for sock, reader in attachments:
                reader.close()
                sock.close()
            if broker.poll() is None:
                broker.terminate()
                broker.wait(timeout=40)
            log.close()


if __name__=='__main__':
    main()
