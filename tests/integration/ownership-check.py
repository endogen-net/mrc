#!/usr/bin/env python3
"""Synthetic public-owner integration; no Host, sockets, live Auth or provider.
Build first with make PROFILE=debug ALL=1. Pass --bin-dir for a shared target/debug.
All profiles, stores, endpoint fixtures and logs live in a temporary directory.
"""
import argparse
import copy
import json
import os
import pathlib
import subprocess
import tempfile
import uuid

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--bin-dir', type=pathlib.Path)
args = parser.parse_args()
source = pathlib.Path(__file__).resolve().parents[2] / "components"
names = ('goal', 'setup', 'state', 'context', 'submit', 'run', 'execute', 'consolidate')
binaries = {name: (args.bin_dir / ('mrc-'+name) if args.bin_dir else source/name/'target/debug'/('mrc-'+name)).resolve() for name in names}
assert all(path.is_file() for path in binaries.values()), 'Build the selected executables first'
ep = lambda path: dict(command=str(path), args=['invoke'])

def envelope(operation, value, config):
    return dict(protocol='mrc-component', version=1, trace_id=str(uuid.uuid4()), operation=operation, input=value, config=config)

with tempfile.TemporaryDirectory(prefix='mrc-ownership-') as temporary:
    root = pathlib.Path(temporary)
    environment = {**os.environ, 'HOME':temporary, 'XDG_CONFIG_HOME':str(root/'config'),
                   'XDG_STATE_HOME':str(root/'state'), 'XDG_DATA_HOME':str(root/'data')}
    def invoke(name, request, success=True):
        output = subprocess.run([binaries[name], 'invoke'], input=json.dumps(request)+'\n', text=True,
                                capture_output=True, env=environment, timeout=30)
        assert (output.returncode == 0) == success, (name, output.returncode, output.stderr)
        assert 'fixture-secret' not in output.stdout+output.stderr
        if success:
            product = json.loads(output.stdout)
            assert product['trace_id'] == request['trace_id']
            return product['result']
        return output
    fixture = root/'synthetic'
    fixture.write_text('''#!/usr/bin/env python3
import json,pathlib,sys
r=json.loads(sys.stdin.readline()); root=pathlib.Path(__file__).parent
with (root/'calls.jsonl').open('a') as log:log.write(json.dumps(dict(operation=r['operation'],input=r['input']))+'\\n')
p=dict(protocol='mrc-component',version=1,trace_id=r['trace_id'])
if r.get('request_id') is not None:p['request_id']=r['request_id']
if r['operation']=='credentials':
 assert r['input']==dict(account_id='synthetic-account')
 p['result']=dict(account_id='synthetic-account',access_token='fixture-secret',expires_at=4102444800)
elif r['operation']=='turn':
 assert r['config']['credentials']['access_token']=='fixture-secret'
 assert r['config']['settings']['model']=='goal-model'
 assert r['config']['settings']['reasoning_effort']=='high'
 assert r['input']['tools']==[]
 text='accepted'
 p['result']=dict(result_complete=True,turn=dict(text=text,calls=[],continuation=dict(version=1,provider='openai_responses',output=[dict(type='message',role='assistant',status='completed',content=[dict(type='output_text',text=text)])])))
else:raise AssertionError(r['operation'])
print(json.dumps(p))
''')
    fixture.chmod(0o700)
    calls = lambda: [json.loads(line) for line in (root/'calls.jsonl').read_text().splitlines()] if (root/'calls.jsonl').exists() else []
    goal_config = dict(database_path=str(root/'goal.sqlite'))
    state_config = dict(database_path=str(root/'history.sqlite'))
    for owner,config in [('goal',goal_config),('state',state_config)]:
        invoke(owner,envelope('database_init',{},config))
    definition = dict(name='/synthetic-goal',instructions='preserve exact input',scope_id='distinct-scope',runtime_ref='personal',
                      model='goal-model',reasoning_effort='high',account='synthetic-account',locations=[])
    goal = invoke('goal',envelope('goal_create',dict(definition=definition),goal_config))['goal']
    profile_dir = root/'profiles'; profile_dir.mkdir()
    runtime = json.loads((source/'../tests/components/submit/fixtures/standalone.json').read_text())['input']['runtime']['definition']
    runtime.update(auth_endpoint=ep(fixture),account='unused-profile-account',run_endpoint=ep(binaries['run']),launch_cwd=temporary)
    runtime['execution'].update(turn_endpoint=ep(fixture),execute_endpoint=ep(binaries['execute']))
    runtime['execution']['settings'].update(model='unused-profile-model',reasoning_effort='low')
    def save_profile():
        (profile_dir/'personal.json').write_text(json.dumps(runtime))
        return invoke('setup',envelope('profile_get',dict(directory=str(profile_dir),name='personal',account='synthetic-account'),{}))
    profile = save_profile()
    prompt = '  exact first prompt\nsecond line  '
    request = envelope('run',dict(selection=dict(type='goal',endpoint=ep(binaries['goal']),config=goal_config,goal=dict(id=goal['id']),expected_revision=goal['revision']),
        runtime=dict(type='profile',directory=str(profile_dir),name='personal',expected_revision=profile['revision']),
        prompt=prompt,overrides={}),
        dict(setup_endpoint=ep(binaries['setup']),auth_endpoint=ep(fixture),consolidate_endpoint=ep(binaries['consolidate']),output_mode='single'))
    # Failed guards must precede token acquisition and model effects.
    for field,bad in [('selection',goal['revision']+1),('runtime','0'*64)]:
        rejected=copy.deepcopy(request); rejected['input'][field]['expected_revision']=bad
        out=invoke('submit',rejected,False); assert not out.stdout and not calls()
    rejected=copy.deepcopy(request); rejected['input']['runtime']['name']='other'
    out=invoke('submit',rejected,False); assert not out.stdout and not calls()
    first=invoke('submit',request); carry=first['carry_forward']; assert carry['complete']
    request['trace_id']=str(uuid.uuid4()); request['input']['carry_forward']=carry; request['input']['prompt']='next'
    second=invoke('submit',request); assert second['result_complete']
    turns=[call['input']['context'] for call in calls() if call['operation']=='turn']
    assert [entry['message']['content'] for entry in turns[0] if entry['type']=='message' and entry['message']['role']=='user']==[prompt]
    assert [entry['message']['content'] for entry in turns[1] if entry['type']=='message' and entry['message']['role']=='user']==[prompt,'next']
    assert second['carry_forward']['history'][:len(carry['history'])]==carry['history']
    # Scoped Context and recording use the distinct scope, not Goal identity.
    context_config=dict(state=dict(endpoint=ep(binaries['state']),config=state_config),history_projection='conversation_v1',replay_format='openai_responses_v1',
                        budget_bytes=1048576,max_source_bytes=33554432,history_page_size=100,max_history_interactions=10000,source_timeout_seconds=0,build_timeout_seconds=0)
    runtime['context']=dict(endpoint=ep(binaries['context']),config=context_config,policies=[])
    runtime['recording']=dict(state_endpoint=ep(binaries['state']),database_path=state_config['database_path'],timeout_seconds=30)
    profile=save_profile(); request['input']['runtime']['expected_revision']=profile['revision']
    request['input'].pop('carry_forward');request['input']['prompt']=prompt; request['trace_id']=str(uuid.uuid4())
    scoped=invoke('submit',request);assert scoped['result_complete'] and 'carry_forward' not in scoped
    recorded=invoke('state',envelope('history_read',dict(scope_id='distinct-scope',after_ordinal=0,limit=100),state_config))
    assert recorded['through_ordinal']==1 and len(recorded['entries'])==1
    assert recorded['entries'][0]['input']==[dict(type='message',message=dict(role='user',content=prompt))]
    assert len([call for call in calls() if call['operation']=='credentials'])==3
    # Local callers may share a State endpoint reached over SSH. This fixture
    # runs the real State executable through Invocation's SSH command path; it
    # does not establish actual network/SSH behavior.
    ssh=root/'fixture-ssh'
    ssh.write_text('''#!/usr/bin/env python3
import os,pathlib,sys
with pathlib.Path(__file__).with_name('ssh-calls').open('a') as log:log.write('call\\n')
os.execv('/bin/sh',['/bin/sh','-c',sys.argv[-1]])
''')
    ssh.chmod(0o700)
    connection=dict(ssh_binary=str(ssh),config_file='/dev/null',destination='fixture-host')
    local_runtime=copy.deepcopy(runtime);local_selection=copy.deepcopy(request['input']['selection'])
    remote_state={**ep(binaries['state']), 'ssh':connection}
    runtime['context']['config']['state']['endpoint']=remote_state
    runtime['recording']['state_endpoint']=remote_state
    runtime['execution']['execute_endpoint']['ssh']=connection
    profile=save_profile();request['input']['runtime']['expected_revision']=profile['revision']
    request['input']['selection']=dict(type='scoped',scope_id='remote-state-scope',instructions='',paths=[])
    request['input']['overrides']=dict(account='synthetic-account',model='goal-model',effort='high')
    request['trace_id']=str(uuid.uuid4())
    remote_scoped=invoke('submit',request);assert remote_scoped['result_complete']
    remote_recorded=invoke('state',envelope('history_read',dict(scope_id='remote-state-scope',after_ordinal=0,limit=100),state_config))
    assert remote_recorded['through_ordinal']==1 and len(remote_recorded['entries'])==1
    assert len((root/'ssh-calls').read_text().splitlines())>=3
    runtime=local_runtime;request['input']['selection']=local_selection;request['input']['overrides']={}
    # Inject a State append after Context capture, immediately before actual Run.
    wrapper=root/'race-run'
    wrapper.write_text('''#!/usr/bin/env python3
import json,os,subprocess,sys,uuid
r=json.loads(sys.stdin.readline());c=r['config']['recording'];assert c['scope']['expected_history_head']==1
q=dict(protocol='mrc-component',version=1,trace_id=str(uuid.uuid4()),operation='interaction_record',config=dict(database_path=c['database_path']),input=dict(scope_id=c['scope']['scope_id'],expected_history_head=1,input='racing writer',execution=None,settlement=dict(outcome='completed',conversation=[dict(kind='message',role='user',content='racing writer')],response=None)))
p=subprocess.run([c['state_endpoint']['command'],'invoke'],input=json.dumps(q)+'\\n',text=True,capture_output=True);assert p.returncode==0,p.stderr
fd=os.memfd_create('frozen-request',0);os.write(fd,(json.dumps(r)+'\\n').encode());os.lseek(fd,0,0);os.dup2(fd,0);os.close(fd)
os.execv(sys.argv[1],[sys.argv[1],'invoke'])
''')
    wrapper.chmod(0o700);runtime['run_endpoint']=dict(command=str(wrapper),args=[str(binaries['run'])])
    profile=save_profile();request['input']['runtime']['expected_revision']=profile['revision'];request['trace_id']=str(uuid.uuid4())
    before=calls();out=invoke('submit',request,False);assert calls()==before,'stale head reached Auth/Turn'
    assert any(json.loads(line)['level']=='error' for line in out.stderr.splitlines())
    print('PASS: selection guards, Goal model authority, exact prompt, source credentials, store-free carry-forward, scoped recording, shared SSH State selection, stale-head effect prevention')
