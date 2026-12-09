#!/usr/bin/env python3
"""Actual OpenSSH across two test-owned chroot filesystems on loopback.
Requires root/chroot/mknod and sshd; these are simulated hosts, not physical hosts.
No installed services, live keys, accounts or deployment profiles are used.
"""
import argparse,base64,importlib.util,json,os,pathlib,re,shutil,signal,socket,stat,subprocess,tempfile,time
spec=importlib.util.spec_from_file_location('gate_test',pathlib.Path(__file__).resolve().parents[1] / 'integration/runtime/runtime-gate.py');m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
def run(args,**kwargs):return subprocess.run([str(a) for a in args],check=True,capture_output=True,**kwargs)
def copy_binary(root,path):
    path=pathlib.Path(path);dest=root/str(path).lstrip('/');dest.parent.mkdir(parents=True,exist_ok=True);shutil.copy2(path,dest)
    out=run(['ldd',path]).stdout.decode()
    for lib in re.findall(r'(?:=>\s+)?(/[^\s()]+)',out):
        src=pathlib.Path(lib);dst=root/lib.lstrip('/');dst.parent.mkdir(parents=True,exist_ok=True)
        if not dst.exists():shutil.copy2(src,dst)
def control(sock,command,keep=False):
    s=socket.socket(socket.AF_UNIX);s.settimeout(60);s.connect(str(sock));s.sendall((json.dumps(dict(protocol='mrc-broker',version=5,command=command))+'\n').encode())
    f=s.makefile('rb');v=json.loads(f.readline())['reply']
    if keep:return v,s,f
    f.close();s.close();return v
class Remote:
    def __init__(self,d,name,bins,key,hostkey):
        self.root=d/name;self.root.mkdir(mode=0o755)
        for p in ['run/sshd','etc','root','dev','tmp','usr/local/bin']:(self.root/p).mkdir(parents=True,exist_ok=True)
        for binary in ['/usr/sbin/sshd','/bin/sh','/usr/bin/true']:
            copy_binary(self.root,binary)
        for binary in ['mrc-execute','mrc-runtime-invoke','mrc-tool-queue','mrc-tool-understanding']:
            src=bins/binary;dst=self.root/'usr/local/bin'/binary;shutil.copy2(src,dst)
            for lib in re.findall(r'(?:=>\s+)?(/[^\s()]+)',run(['ldd',src]).stdout.decode()):
                dst=self.root/lib.lstrip('/');dst.parent.mkdir(parents=True,exist_ok=True)
                if not dst.exists():shutil.copy2(lib,dst)
        (self.root/'etc/passwd').write_text('root:x:0:0:root:/root:/bin/sh\nsshd:x:100:100:sshd:/run/sshd:/bin/sh\n')
        (self.root/'etc/group').write_text('root:x:0:\nsshd:x:100:\n')
        (self.root/'etc/shadow').write_text('root:NP:19000:0:99999:7:::\n')
        (self.root/'etc/nsswitch.conf').write_text('passwd: files\ngroup: files\nshadow: files\nhosts: files\n')
        (self.root/'etc/hosts').write_text('127.0.0.1 localhost\n')
        for device_name,dev in [('null',(1,3)),('zero',(1,5)),('urandom',(1,9)),('random',(1,8))]:
            os.mknod(self.root/'dev'/device_name,stat.S_IFCHR|0o666,os.makedev(*dev))
        shutil.copy2(str(key)+'.pub',self.root/'etc/client.pub');shutil.copy2(hostkey,self.root/'etc/hostkey')
        with socket.socket() as s:s.bind(('127.0.0.1',0));self.port=s.getsockname()[1]
        (self.root/'etc/sshd_config').write_text(f'''Port {self.port}
ListenAddress 127.0.0.1
HostKey /etc/hostkey
PidFile /run/sshd.pid
AuthorizedKeysFile /etc/client.pub
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin yes
StrictModes yes
AllowStreamLocalForwarding yes
StreamLocalBindMask 0177
StreamLocalBindUnlink no
LogLevel ERROR
''')
        self.log=open(d/(name+'-sshd.log'),'wb')
        self.proc=subprocess.Popen(['/usr/sbin/chroot',str(self.root),'/usr/sbin/sshd','-D','-e','-f','/etc/sshd_config'],stdout=self.log,stderr=self.log)
        self.config=d/(name+'-ssh.conf');known=d/(name+'-known')
        keydata=pathlib.Path(str(hostkey)+'.pub').read_text().split()[:2];known.write_text(f'[127.0.0.1]:{self.port} '+ ' '.join(keydata)+'\n')
        self.config.write_text(f'Host test\n HostName 127.0.0.1\n Port {self.port}\n User root\n IdentityFile {key}\n IdentitiesOnly yes\n UserKnownHostsFile {known}\n StrictHostKeyChecking yes\n ForwardAgent no\n BatchMode yes\n LogLevel ERROR\n')
        until=time.monotonic()+10
        while True:
            assert self.proc.poll() is None,(d/(name+'-sshd.log')).read_text()
            try:run(self.ssh('/usr/bin/true'));break
            except subprocess.CalledProcessError as e:
                assert time.monotonic()<until,e.stderr.decode();time.sleep(.03)
    def ssh(self,command):return ['/usr/bin/ssh','-F',str(self.config),'-T','test',command]
    def directory(self,absolute):
        p=self.root/str(absolute).lstrip('/');p.mkdir(parents=True,exist_ok=True);p.chmod(0o700)
    def export(self,d,id,sock):return dict(ssh_binary='/usr/bin/ssh',destination='test',config_file=str(self.config),control_path=str(d/(id+'.ctl')),remote_socket=str(sock))
    def close(self):
        self.proc.terminate();self.proc.wait(timeout=10);self.log.close()
def main(bins):
    try:
        with socket.socket(socket.AF_UNIX):pass
        with socket.socket(socket.AF_INET):pass
    except PermissionError:
        raise SystemExit('BLOCKED: environment denies socket creation; run this harness on the target Linux machine')
    if os.geteuid()!=0:raise SystemExit('BLOCKED: root/chroot/mknod required for isolated same-path producer test')
    with tempfile.TemporaryDirectory(prefix='mrc-ssh-') as tmp:
        d=pathlib.Path(tmp);d.chmod(0o700);key=d/'client';hostkey=d/'host';run(['ssh-keygen','-q','-t','ed25519','-N','','-f',key]);run(['ssh-keygen','-q','-t','ed25519','-N','','-f',hostkey])
        remotes=[];gates=[];broker=None
        try:
            for name in ['B','C']:remotes.append(Remote(d,name,bins,key,hostkey))
            B,C=remotes
            for remote in remotes:remote.directory(d)
            db=d/'queue.db';assert m.invoke(bins/'mrc-queue',m.request('database_init',{},dict(database_path=str(db))))[0]==0
            gate_socket=d/'gate.sock'
            g=m.Gate(bins,d,dict(queue=m.endpoint(bins/'mrc-queue')),exports=[B.export(d,'gate-B',gate_socket),C.export(d,'gate-C',gate_socket)]);gates.append(g)
            # Broker commissioning is independent of a viewer attachment.
            directory=d/'broker';brokerlog=open(d/'broker.log','wb');broker=subprocess.Popen([str(bins/'mrc-broker'),'--directory',str(directory)],stdout=brokerlog,stderr=brokerlog)
            until=time.monotonic()+10
            while True:
                try:opened=control(directory/'control.sock',dict(operation='open',target_id='shared'));break
                except (FileNotFoundError,ConnectionRefusedError):assert broker.poll() is None and time.monotonic()<until;time.sleep(.01)
            output_socket=pathlib.Path(opened['socket_path'])
            for name,remote in [('B',B),('C',C)]:
                remote.directory(directory)
                exp=remote.export(d,'broker-'+name,output_socket)
                assert control(directory/'control.sock',dict(operation='expose',target_id='shared',export_id=name,export=exp))['type']=='exposed'
                assert control(directory/'control.sock',dict(operation='expose',target_id='shared',export_id=name,export=exp))['type']=='exposed'
            reply,viewer,reader=control(directory/'control.sock',dict(operation='attach',target_id='shared'),True);assert reply['type']=='attached'
            target=dict(id='shared',socket_path=str(output_socket),select=dict(kinds=['diagnostic','result'],components=['mrc-tool-queue','mrc-queue']))
            cfg=dict(paths=['/usr/local/bin/mrc-tool-queue'],runtime=dict(gate_sockets=dict(queue=str(gate_socket))),tool_config={'/usr/local/bin/mrc-tool-queue':dict(database_path=str(db),goal='remote',input_origin='system',execution={})})
            for remote in [B,C]:
                req=m.request('execute',dict(calls=[dict(id='remote',name='queue_append',arguments=dict(text='actual SSH tool'))]),cfg);req['output_targets']=[target]
                p=run(remote.ssh('/usr/local/bin/mrc-execute invoke'),input=(json.dumps(req)+'\n').encode(),timeout=20)
                product=json.loads(p.stdout);assert product['result']['batch']['results'][0]['status']=='completed',product
            emitters=set()
            while emitters!={'mrc-tool-queue','mrc-queue'}:
                record=json.loads(reader.readline());assert record['trace_id']==m.TRACE and record['target_id']=='shared';emitters.add(record['component'])
            reader.close();viewer.close()
            code,p,e=m.invoke(bins/'mrc-queue',m.request('read',dict(goal='remote',limit=10),dict(database_path=str(db))));assert code==0 and len(p['result']['items'])==2
            print('PASS real remote Execute/tool via two managed SSH exports; same frozen output path from remote tool and local Queue',flush=True)
            # The saved profile's explicit remote discovery preserves launcher arguments.
            profile=json.loads((pathlib.Path(__file__).parents[2]/'tests/components/setup/fixtures/runtime.json').read_text())
            profile['context']=None;profile['recording']=None;profile['execution']['tool_binaries']=cfg['paths'];profile['execution']['tool_config']=cfg['tool_config'];profile['execution']['runtime']=cfg['runtime']
            for field,name in [('auth_endpoint','mrc-auth'),('run_endpoint','mrc-run')]:profile[field]=dict(command=str(bins/name),args=['invoke'])
            profile['execution']['turn_endpoint']=dict(command=str(bins/'mrc-turn'),args=['invoke'])
            profile['execution']['execute_endpoint']=dict(command='/usr/bin/ssh',args=B.ssh('/usr/local/bin/mrc-execute invoke')[1:],discovery=dict(args=B.ssh('/usr/local/bin/mrc-execute describe --json')[1:],invocation=['invoke']))
            # A dedicated noninteractive Setup harness verifies discovery and tool catalogue.
            profile_path=d/'remote-runtime.json';profile_path.write_text(json.dumps(profile))
            run([bins/'mrc-setup','check-runtime',profile_path],timeout=30)
            print('PASS explicit remote profile discovery and real remote tool catalogue',flush=True)
        finally:
            if broker and broker.poll() is None:broker.terminate();assert broker.wait(timeout=40)==0
            for g in gates:g.close()
            for remote in remotes:remote.close()
if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--bin-dir',type=pathlib.Path,required=True);main(p.parse_args().bin_dir.resolve())
