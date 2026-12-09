#!/usr/bin/env python3
"""Executable reporting and service-client failures, without service listeners.
Build all binaries, then run: python3 tests/integration/reporting-entrypoints.py /absolute/target/debug
Only test-owned paths and deliberately invalid input are used.
"""
import json, os, subprocess, sys, tempfile, uuid
from pathlib import Path

BINARIES = '''mrc-artifact mrc-auth mrc-broker mrc-broker-client mrc-cli mrc-consolidate mrc-context mrc-error mrc-execute mrc-flow mrc-goal mrc-host-client mrc-observe mrc-policy mrc-queue mrc-run mrc-runtime-gate mrc-runtime-invoke mrc-setup mrc-state mrc-submit mrc-tool-artifact mrc-tool-broker mrc-tool-code mrc-tool-exec mrc-tool-files mrc-tool-git mrc-tool-goal mrc-tool-host mrc-tool-inform mrc-tool-tmux mrc-run-scratch mrc-goal-scratch mrc-tool-compare mrc-tool-queue mrc-tool-setup mrc-tool-understanding mrc-turn mrc-understanding mrcd'''.split()
MACHINE = [x for x in BINARIES if x not in {'mrc-broker','mrc-cli','mrc-observe','mrc-runtime-gate','mrcd'}]

def frames(raw):
    assert raw and raw.endswith(b'\n'), raw
    result=[]
    for line in raw.splitlines(keepends=True):
        assert len(line)<=65536
        value=json.loads(line)
        assert value['protocol']=='mrc-message' and value['version']==2
        result.append(value)
    return result

def main():
    binaries=Path(sys.argv[1]).resolve()
    env=os.environ.copy();env.pop('MRC_ERROR_SOCKET',None)
    for name in BINARIES:
        result=subprocess.run([str(binaries/name),'--mrc-invalid-test-argument'],input=b'',capture_output=True,env=env,timeout=10)
        records=frames(result.stderr)
        assert result.returncode==2,(name,result.returncode,records)
        assert records[-1]['outcome']=='rejected'
    print(f'PASS: invalid CLI emits v2 rejection for all {len(BINARIES)} executables')
    with open('/dev/full','wb') as sink:
        for name in BINARIES:
            if name=='mrc-observe':continue # launcher has no presentation CLI
            result=subprocess.run([str(binaries/name)]+(['describe','--json'] if name=='mrc-error' else ['--help']),input=b'',stdout=sink,stderr=subprocess.PIPE,env=env,timeout=10)
            records=frames(result.stderr)
            assert result.returncode==3 and records[-1]['outcome']=='delivery_failed',(name,result.returncode,records)
    print(f'PASS: required static output failure is reported for {len(BINARIES)-1} presentation entry points')
    for name in MACHINE:
        result=subprocess.run([str(binaries/name),'invoke'],input=b'{"trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"untrusted",\n',capture_output=True,env=env,timeout=10)
        records=frames(result.stderr)
        assert result.returncode==2,(name,result.returncode,records)
        assert all('trace_id' not in x and 'request_id' not in x for x in records),(name,records)
    print(f'PASS: invalid input does not admit correlation in {len(MACHINE)} machine entry points')
    with tempfile.TemporaryDirectory(prefix='mrc-client-evidence-') as directory:
        for name,operation,key in [('mrc-host-client','activity_list','host_socket_path'),('mrc-broker-client','endpoint_list','broker_socket_path')]:
            request=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),request_id='external-root',operation=operation,input={},config={key:str(Path(directory)/'absent.sock')})
            raw=json.dumps(request).encode()+b'\n'
            result=subprocess.run([str(binaries/name),'invoke'],input=raw,capture_output=True,env=env,timeout=10)
            records=frames(result.stderr);native=[x for x in records if x.get('facts',{}).get('native',{}).get('errno') is not None]
            assert result.returncode==1 and native,(name,result.returncode,records)
            assert native[0]['request_id']=='external-root'
            primary=[x for x in records if x.get('disposition')=='terminal'][-1]
            assert native[0]['report_id'] in primary['causes']
            assert json.loads(result.stdout)['result']['result_complete'] is False
            with open('/dev/full','wb') as sink:
                result=subprocess.run([str(binaries/name),'invoke'],input=raw,stdout=sink,stderr=subprocess.PIPE,env=env,timeout=10)
            records=frames(result.stderr);terminals=[x for x in records if x.get('disposition')=='terminal']
            assert result.returncode==3 and len(terminals)==2,(name,result.returncode,records)
            assert terminals[-1]['outcome']=='delivery_failed'
            assert terminals[0]['report_id'] in terminals[-1]['causes']
            assert terminals[-1]['facts']['native']['errno'] is not None
    print('PASS: Host/Broker native socket evidence, opaque request identity, primary plus delivery failure')

if __name__=='__main__':main()
