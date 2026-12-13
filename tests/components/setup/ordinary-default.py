#!/usr/bin/env python3
"""Run against a built suite. No account, model request, service or source checkout required."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import uuid

suite = Path(sys.argv[1]).resolve(strict=True)
account = str(uuid.uuid4())


def command(name, *args, data=None, fail=False):
    p = subprocess.run([suite / name, *args], input=data, capture_output=True, text=True,
                       cwd=work, env=env, timeout=60)
    assert (p.returncode != 0) == fail, (name, args, p.returncode, p.stderr[:800])
    return p.stderr if fail else p.stdout


def invoke(name, operation, config, **fields):
    trace = str(uuid.uuid4())
    data = dict(protocol='mrc-component', version=1, trace_id=trace, request_id='test',
                operation=operation, config=config, input=fields)
    product = json.loads(command(name, 'invoke', data=json.dumps(data) + '\n'))
    assert product['trace_id'] == trace and product['request_id'] == 'test'
    return product['result']


def snapshot():
    return {f.relative_to(root): hashlib.sha256(f.read_bytes()).digest()
            for f in root.rglob('*') if f.is_file()}


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    work, auth = root / 'work here', root / 'auth'
    work.mkdir()
    auth.mkdir()
    env = dict(HOME=tmp, PATH='/usr/bin:/bin', XDG_CONFIG_HOME=str(root / 'config'),
               XDG_DATA_HOME=str(root / 'data'), XDG_STATE_HOME=str(root / 'state'))
    register = root / 'config/mrc/environments.yaml'
    reg = ['--registry-path', register]
    ordinary = [*reg, 'init-config', '--auth-directory', auth, '--enable-error-retention']
    wizard = [*reg, '--init-config', '--auth-directory', auth]
    command('mrc-cli', *ordinary)
    command('mrc-wizard', *wizard)
    entries = dict(row.split('\t')[:2] for row in command('mrc-cli', *reg, 'environments').splitlines())
    assert set(entries) == {'ordinary', 'wizard'}
    entry = Path(entries['ordinary'])
    direct = ['--environment-config', entry]
    args = ['ordinary-default', *direct, '--account', account, '--workdir', work]
    before = snapshot()
    preview = json.loads(command('mrc-setup', *args))
    assert preview['created'] is False
    assert command('mrc-setup', *args[:-1], 'relative', '--create', fail=True)
    assert before == snapshot()
    # Existing stores and profiles remain untouched even on a partially initialized account.
    store = Path(preview['runtime']['recording']['database_path'])
    store.parent.mkdir(parents=True, exist_ok=True)
    store.write_bytes(b'preserve this store')
    occupied = snapshot()
    assert 'conflict' in command('mrc-setup', *args, '--create', fail=True)
    assert occupied == snapshot()
    store.unlink()

    # Reproduce the original invalid advertisement without modifying the installed suite.
    # A rejected descriptor must fail before publication, never disable automatic capture.
    with tempfile.TemporaryDirectory() as isolated:
        isolated = Path(isolated)
        bad = json.loads(command('mrc-artifact', 'describe', '--json'))
        contract = next(c for c in bad['contracts'] if c['id'] == 'artifact.allocate')
        bad['contracts'].append(dict(contract, id='artifact.invoke', request={'oneOf': [contract['request']]}))
        (isolated / 'bad.json').write_text(json.dumps(bad) + '\n')
        for f in suite.iterdir():
            if f.is_file() and (f.name.startswith('mrc-') or f.name == 'mrcd'):
                if f.name == 'mrc-setup':
                    shutil.copy(f, isolated / f.name)
                elif f.name != 'mrc-artifact':
                    (isolated / f.name).symlink_to(f)
        fake = isolated / 'mrc-artifact'
        fake.write_text('#!/bin/sh\ncat "$(dirname "$0")/bad.json"\n')
        fake.chmod(0o700)
        before = snapshot()
        error = command(isolated / 'mrc-setup', *args, '--create', fail=True)
        assert 'conflicting independent operation' in error, error[:700]
        assert before == snapshot()
    receipt = json.loads(command('mrc-setup', *args, '--create'))
    assert receipt['created'] and receipt['creation']['discovered_tools'] > 0
    assert receipt['services'] == preview['services']
    assert Path(receipt['auth_directory']) == auth and not list(auth.iterdir())
    for name in ('error', 'host', 'broker', 'gate'):
        argv = receipt['services'][name]
        assert Path(argv[0]).parent == suite
        if name != 'error':
            assert argv[:4] == [str(suite / 'mrc-observe'), '--error-socket', receipt['cli_error_socket'], '--']
    assert receipt['services']['gate'][-1] == receipt['gate_file']
    runtime = json.loads(Path(receipt['runtime_file']).read_text())
    runtime.pop('metadata')
    assert runtime == preview['runtime']
    gate = json.loads(Path(receipt['gate_file']).read_text())
    assert gate == preview['gate']
    routes = runtime['execution']['runtime']['gate_sockets']
    assert set(routes) == set(gate['targets']) and set(routes.values()) == {gate['socket_path']}
    assert gate['targets']['goal_scratch']['config']['scratch']['goal_database'] == str(store) + '.goal-scratch.sqlite'
    docs = {ref['name']: json.loads((Path(runtime['tool_directory']) / (ref['name'] + '.json')).read_text())
            for ref in runtime['tool_profiles']}
    assert docs == preview['tool_profiles']
    tools = docs['ordinary-tools']
    binaries = {Path(p).name for p in tools['tool_binaries']}
    assert not binaries.intersection({'mrc-tool-' + n for n in ('setup','runtime','host','broker','queue')})
    assert {'mrc-tool-artifact','mrc-tool-state','mrc-tool-goal','mrc-tool-inform','mrc-tool-tmux',
            'mrc-tool-compare','mrc-run-scratch','mrc-goal-scratch'} <= binaries
    assert docs['operator-terminal']['tool_binaries'] == [str(suite / 'mrc-tool-terminal')]
    reader = tools['history_reader']
    assert reader['database_path'] == runtime['context']['config']['state']['config']['database_path'] == str(store)
    assert reader['binary'] == str(suite / 'mrc-tool-state') and reader['binary'] in tools['tool_binaries']
    assert reader['name'] == 'state_interaction_get' and 'state' in routes
    assert runtime['error_socket'] == receipt['cli_error_socket']
    for tool in ('exec', 'git', 'code', 'files', 'tmux'):
        cfg = tools['tool_config'][str(suite / ('mrc-tool-' + tool))]
        assert cfg['default_cwd' if tool == 'exec' else 'cwd'] == str(work)
    assert runtime['execution']['workdir'] == str(work)
    check = command('mrc-setup', 'check-runtime', receipt['runtime_file'], *direct)
    assert '[OK] mrc-artifact' in check and 'Gate tool-family declarations verified' in check
    goal = json.loads(command('mrc-setup', 'default-goal', '--goal-binary', suite / 'mrc-goal', *direct))['goal']
    assert goal['name'] == receipt['goal'] == '/main' and goal['runtime_ref'] == 'default-custom'
    assert goal['scope_id'] == receipt['creation']['scope_id'] and goal['account'] == account
    paths = invoke('mrc-goal', 'goal_path_list', tools['tool_config'][str(suite / 'mrc-tool-goal')]['goal'],
                   goal={'name': goal['name']})['entries']
    assert [p['path'] for p in paths if p['working_directory']] == [str(work)]
    history = runtime['context']['history']
    result = invoke('mrc-context', 'build', runtime['context']['config'], scope_id=goal['scope_id'],
                    instructions='', additional_instructions='', prompt='test', policies=[], paths=[],
                    window=dict(reader=reader['name'], recent=history['recent'], notes=history['notes']))
    assert result['sources']['scope_id'] == goal['scope_id']
    artifact = runtime['execution']['artifact']
    assert artifact['binary'] == str(suite / 'mrc-artifact') and 'artifact' in routes
    assert str(suite / 'mrc-tool-artifact') in tools['tool_binaries']
    config = {'store_root': artifact['store_root']}
    allocation = invoke('mrc-artifact', 'allocate', config)
    (Path(allocation['directory']) / 'test').write_bytes(b'retained')
    read = invoke('mrc-artifact', 'retrieve', config, artifact_id=allocation['artifact_id'],
                  relative_path='test', offset=0, max_bytes=8)
    assert base64.b64decode(read['data']) == b'retained'

    before = snapshot()
    command('mrc-cli', *ordinary)
    command('mrc-wizard', *wizard)
    command('mrc-cli', *reg, 'init-config', '--auth-directory', root / 'other', fail=True)
    command('mrc-wizard', *reg, '--init-config', '--auth-directory', root / 'other', fail=True)
    assert 'conflict' in command('mrc-setup', *args, '--create', fail=True)
    assert before == snapshot()
    print('Ordinary setup passed with', receipt['creation']['discovered_tools'], 'discovered tools')
