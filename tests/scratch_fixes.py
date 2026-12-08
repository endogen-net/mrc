"""Focused native regressions loaded by scratch.py --fixes-only; no account or installation."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time
import uuid


def request(op, args, cfg):
    return dict(protocol="mrc-component",version=1,trace_id=str(uuid.uuid4()),request_id=str(uuid.uuid4()),operation=op,input=args,config=cfg)


def raw(binary, req, prefix=()):
    p=subprocess.run([*prefix,str(binary),"invoke"],input=json.dumps(req)+"\n",capture_output=True,text=True,timeout=25)
    product=json.loads(p.stdout) if p.stdout.strip() else None
    if product:
        assert (product['trace_id'],product['request_id'])==(req['trace_id'],req['request_id'])
    return p,product


def checks(s,fixture,root):
    # The executor sees an empty, overlaid owner directory, not the owner's DB.
    owner=root/'owner-store';owner.mkdir()
    isolated=root/'isolated-store';isolated.mkdir()
    owner_gate=fixture.Gate(s.BINS,root,{'goal_scratch':dict(command=str(s.BINS/s.GOAL),args=['invoke'],
        config={'scratch':{'owner':True,'goal_database':str(owner/'notes.sqlite')}})},name='isolated-owner')
    cfg=s.binding(root,'goal');cfg['goal_scratch_gate']['socket_path']=str(owner_gate.socket)
    def goal(op,args,config=cfg,prefix=()):
        config=json.loads(json.dumps(config));config['scratch']['call_id']=str(uuid.uuid4())
        p,v=raw(s.BINS/s.GOAL,request('goal_scratch_'+op,args,config),prefix)
        assert p.returncode==0,(p.stderr,p.stdout)
        return v['result']
    try:
        note=goal('write',dict(title='shared',summary='one owner',body='old'))
        if shutil.which('bwrap') is None:
            raise AssertionError('bwrap required for isolated-filesystem routing acceptance')
        prefix=['bwrap','--bind','/','/','--bind',str(isolated),str(owner),'--unshare-user','--unshare-pid','--die-with-parent','--']
        assert goal('read',dict(id=note['id']),prefix=prefix)['body']=='old'
        goal('revise',dict(id=note['id'],expected_revision=1,body='new'),prefix=prefix)
        cc=s.binding(root,'compare');cc['goal_scratch_gate']=cfg['goal_scratch_gate']
        p,v=raw(s.BINS/s.COMPARE,request('compare',dict(left={'scratch':dict(pad='goal',id=note['id'],revision=1)},right={'scratch':dict(pad='goal',id=note['id'],revision=2)}),cc),prefix)
        assert p.returncode==0 and not v['result']['equal_in_compared_ranges'],(p.stderr,v)
        assert goal('read',dict(id=note['id']))['body']=='new'
        other=json.loads(json.dumps(cfg));other['scratch']['goal_id']='another-goal'
        assert goal('read',dict(id=note['id']),other)['is_error']
        assert not list(isolated.iterdir()),list(isolated.iterdir())
    finally:
        owner_gate.close()
    print('PASS  Goal owner routing/revisions/Compare across isolated filesystem; no second DB')

    # Invalid Goal storage must not block two provider Turns and a Run note.
    broken=root/'goal.db';broken.write_bytes(b'not a SQLite database\n')
    before=hashlib.sha256(broken.read_bytes()).hexdigest()
    turn=root/'optional-turn.py'
    turn.write_text('''import json,sys
r=json.loads(sys.stdin.readline());idx=r['input']['origin']['invocation']
notes=[e['message']['content'] for e in r['input']['context'] if e['type']=='message' and e['message']['role']=='assistant']
assert not any(n.startswith('Goal Scratch') for n in notes)
if idx==2: assert any(n.startswith('Run Scratch') and 'retained' in n for n in notes)
calls=[dict(id='note',name='run_scratch_write',arguments=dict(title='test',body='retained'))] if idx==1 else []
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text='' if calls else 'OPTIONAL-OK',calls=calls,continuation=dict(provider='fixture',output=[]))))))
''')
    tools={str(s.BINS/b):s.binding(root,k) for b,k in [(s.RUN,'run'),(s.GOAL,'goal')]}
    run_cfg=dict(credentials=dict(type='snapshot',access_token='synthetic',expires_at=9999999999),
        settings=dict(model='fixture',instructions='',reasoning_effort='low',reasoning_summary='none',reasoning_context='current_turn'),
        turn_endpoint=dict(command=sys.executable,args=[str(turn)]),execute_endpoint=dict(command=str(s.BINS/'mrc-execute'),args=['invoke']),
        tool_binaries=list(tools),tool_config=tools,max_turns=2)
    prompt=dict(history=[],items=[dict(type='message',message=dict(role='user',content='fixture'))])
    p,v=raw(s.BINS/'mrc-run',request('run',prompt,run_cfg))
    assert p.returncode==0 and 'OPTIONAL-OK' in json.dumps(v),(p.stderr[-4000:],v)
    assert p.stderr.count('Goal Scratch index unavailable; omitted from context for this Run')==1,p.stderr
    assert hashlib.sha256(broken.read_bytes()).hexdigest()==before
    print('PASS  Unreadable automatic index omitted once; final answer and Run note preserved; DB unchanged')

    # Exercise Compare's actual Execute boundary, including dependency failure.
    store=str(root/'artifacts')
    allocation=s.invoke('mrc-artifact','allocate',{},dict(store_root=store))
    (Path(allocation['directory'])/'log').write_text('raven\n')
    gate=fixture.Gate(s.BINS,root,{'artifact':dict(command=str(s.BINS/'mrc-artifact'),args=['invoke'])},name='compare-artifact')
    try:
        cc=s.binding(root,'compare');cc['artifact_gate']=dict(adapter_binary=str(s.BINS/'mrc-runtime-invoke'),socket_path=str(gate.socket))
        desc=s.invoke(s.COMPARE,'describe_tools',{}, {})['tools'][0]
        cfg=dict(paths=[],catalog=dict(registrations=[dict(path=str(s.BINS/s.COMPARE),description=desc)]),
            capture=False,timeout_seconds=0,tool_config={str(s.BINS/s.COMPARE):cc})
        ref=dict(store_root=store,artifact_id=allocation['artifact_id'],relative_path='log',max_bytes=5)
        def execute(left):
            return raw(s.BINS/'mrc-execute',request('execute',dict(calls=[dict(id='compare',name='compare',arguments=dict(left=left,right=dict(text='raven')))]),cfg))
        p,v=execute(dict(artifact=ref));assert v['result']['status']=='completed',(p.stderr,v)
        result=v['result']['batch']['results'][0]
        assert result['status']=='completed' and 'equal_in_compared_ranges' in json.dumps(result)
        p,v=execute(dict(artifact={**ref,'max_bytes':0}));assert v['result']['status']=='completed',(p.stderr,v)
        assert v['result']['batch']['results'][0]['delivery']['output']['is_error']
        selected=cc.pop('artifact_gate')
        p,v=execute(dict(artifact=ref))
        missing=v['result']['batch']['results'][0]
        assert missing['exchange']['process']['exit_code'] != 0
        assert 'equal_in_compared_ranges' not in json.dumps(missing.get('response'))
        cc['artifact_gate']=selected
        cc['artifact_gate']['socket_path']=str(root/'not-listening')
        p,v=execute(dict(artifact=ref))
        result=v['result']['batch']['results'][0]
        # Execute deliberately delivers valid failed domain products as data;
        # its batch completion is not the nested operation's outcome.
        assert result['exchange']['process']['exit_code']==1
        assert result['response']['result']['result_complete'] is False
        assert not result['response']['result'].get('is_error')
        reports=result['exchange']['observed_reports']
        assert reports['terminal_summary']['outcome']=='failed'
        assert reports['terminal_summary']['request_id']==result['response']['request_id']
        assert reports['terminal_summary']['trace_id']==result['response']['trace_id']
        assert 'equal_in_compared_ranges' not in json.dumps(result.get('response'))
    finally:
        gate.close()
    print('PASS  Compare through Execute: valid comparison, correctable bad range, unavailable Artifact Gate')

    # Synchronize on the owner read actually starting before requesting cancel.
    marker=root/'pending-started'
    pending=root/'pending.py'
    pending.write_text('import sys,time\nfrom pathlib import Path\nsys.stdin.readline()\nPath(sys.argv[1]).write_text("started")\nwhile True: time.sleep(1)\n')
    pending_gate=fixture.Gate(s.BINS,root,{target:dict(command=sys.executable,args=[str(pending),str(marker)]) for target in ['artifact','goal_scratch']},name='pending')
    def cancel_after_started(binary,req):
        marker.unlink(missing_ok=True)
        proc=subprocess.Popen([str(binary),'invoke'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,start_new_session=True)
        proc.stdin.write(json.dumps(req)+'\n');proc.stdin.flush()
        try:
            end=time.monotonic()+10
            while not marker.exists() and proc.poll() is None and time.monotonic()<end: time.sleep(.01)
            assert marker.exists(),'owner read did not start'
            proc.send_signal(signal.SIGTERM)
            out,err=proc.communicate(timeout=15)
            value=json.loads(out)
            assert (value['trace_id'],value['request_id'])==(req['trace_id'],req['request_id'])
            return proc.returncode,value,err
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid,signal.SIGKILL);proc.communicate()
    try:
        cc['artifact_gate']['socket_path']=str(pending_gate.socket)
        req=request('execute',dict(calls=[dict(id='pending',name='compare',arguments=dict(left=dict(artifact=ref),right=dict(text='raven')))]),cfg)
        code,value,err=cancel_after_started(s.BINS/'mrc-execute',req)
        assert 'equal_in_compared_ranges' not in json.dumps(value)
        item=value['result']['batch']['results'][0]
        summary=item['exchange']['observed_reports']['terminal_summary']
        assert item['exchange']['process']['exit_code']==1,(code,value,err)
        assert summary['code']=='cancelled' and summary['outcome'] in ('cancelled','failed'),summary
        assert summary['trace_id']==req['trace_id']
        print('PASS  Compare cancellation through Execute after pending Artifact read starts; no equality result')
        for config in tools.values(): config['goal_scratch_gate']=dict(adapter_binary=str(s.BINS/'mrc-runtime-invoke'),socket_path=str(pending_gate.socket))
        code,value,err=cancel_after_started(s.BINS/'mrc-run',request('run',prompt,run_cfg))
        assert code!=0 and value['result']['turns']==0,(code,value,err)
        assert 'OPTIONAL-OK' not in json.dumps(value)
        assert '"code":"cancelled"' in err,err
        print('PASS  Automatic-index cancellation remains authoritative; zero provider Turns')
    finally:
        pending_gate.close()
