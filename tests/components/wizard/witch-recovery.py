#!/usr/bin/env python3
"""Credential-free native checks after make. Pass build/release/bin on Linux."""
import os
import re
import sqlite3
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

bin_dir = Path(sys.argv[1]).resolve(strict=True)
witch = bin_dir / 'mrc-witch'
wizard = bin_dir / 'mrc-wizard'
with zipfile.ZipFile(witch) as payload:
    names = set(payload.namelist())
    assert {'manifest.json', 'bin/mrc-wizard', 'bin/mrc-bound-tool', 'bin/mrc-cli', 'bin/mrc-tool-inform', 'bin/mrc-tool-tmux', 'bin/mrc-goal-scratch', 'bin/mrc-run-scratch', 'bin/mrc-tool-compare'} <= names
    assert 'bin/mrc-witch' not in names
    # Setup guidance is compiled into Wizard and then packed into Witch. A suite
    # with a stale shared executable or stale payload is not this source's build.
    wizard_bytes = wizard.read_bytes()
    assert payload.read('bin/mrc-wizard') == wizard_bytes, 'stale Witch Wizard payload'
    source = (Path(__file__).resolve().parents[3] / 'components/wizard/src/witch.rs').read_bytes()
    literal = re.search(rb'^const INSTRUCTIONS: &str = r#"(.*?)"#;', source, re.M | re.S)
    assert literal is not None, 'Witch setup guidance must be an internal Rust constant'
    instructions = literal.group(1)
    assert instructions in wizard_bytes, 'Wizard lacks the current Witch setup guidance'
    assert b'mrc-setup ordinary-default --environment-config ENTRY --account ID --workdir DIR --create' in instructions
    assert b'--auth-directory AUTH_DIR --enable-error-retention' in instructions
    assert b"preserve the built-in default's complete tool selection" in instructions
    assert b'not stdout; it cannot substitute for file/exec tools' in instructions
assert not zipfile.is_zipfile(wizard)

with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    config = root / 'c'
    registry = config / 'mrc/environments.yaml'
    registry.parent.mkdir(parents=True)
    originals = {}
    for file in (registry, registry.with_name('commands.yaml'), registry.with_name('keybindings.yaml'),
                 registry.parent / 'environments/wizard/config.yaml'):
        file.parent.mkdir(parents=True, exist_ok=True)
        originals[file] = b'incomplete: [\n'
        file.write_bytes(originals[file])
    env = dict(os.environ, HOME=directory, XDG_CONFIG_HOME=str(config),
               XDG_STATE_HOME=str(root/'s'), XDG_DATA_HOME=str(root/'d'),
               MRC_ENTRY_PATH='invalid inherited path', MRC_REGISTRY_PATH='invalid inherited path',
               MRC_SOURCE_HANDOFF=str(root/'missing'), MRC_ERROR_UPSTREAM='broken')
    witch_data = root/'d/mrc-witch'
    witch_data.mkdir(parents=True)
    for name in ('goals.sqlite', 'state.sqlite', 'queue.sqlite'):
        (witch_data/name).write_bytes(b'old damaged archive')
    result = subprocess.run([witch], input='n\n', text=True, env=env,
                            capture_output=True, timeout=240)
    assert result.returncode == 0 and 'Sign in with ChatGPT to use Witch?' in result.stdout, result
    assert all(file.read_bytes() == original for file, original in originals.items())
    assert not list((root/'d/mrc-witch').glob('release-*'))
    assert not (root/'.local/bin').exists()
    assert all((witch_data/name).read_bytes() == b'old damaged archive'
               for name in ('goals.sqlite', 'state.sqlite', 'queue.sqlite'))
    assert len(list((witch_data/'sessions').iterdir())) == 1
    env = {k:v for k,v in env.items() if not k.startswith('MRC_')}
    registry = root/'working/environments.yaml'
    shared = bin_dir
    def run(*cmd):
        return subprocess.run(cmd, env=env, text=True, capture_output=True, check=True, timeout=240)
    run(shared/'mrc-cli', '--environment-register', registry, 'init-config')
    run(shared/'mrc-wizard', '--init-config', '--registry-path', registry)
    entries = run(shared/'mrc-cli', '--registry-path', registry, 'environments').stdout.splitlines()
    assert {line.split('\t')[0] for line in entries} == {'ordinary', 'wizard'}, entries
    for name in ('ordinary', 'wizard'):
        path = root/f'working/environments/{name}/config.yaml'
        assert path.is_file()
    assert not zipfile.is_zipfile(shared/'mrc-wizard')
    config = root/'working/environments/wizard/config.yaml'
    config.write_text('broken: [\n')
    result = subprocess.run([shared/'mrc-wizard', '--environment-config', config], env=env,
                            capture_output=True, timeout=10)
    assert result.returncode and b'mrc-witch' in result.stderr
    assert config.read_text() == 'broken: [\n'
print('PASS Witch reaches private sign-in, preserves broken working inputs, and shared initialization registers ordinary and Wizard.')

# Optional second argument is wizard-pack from the same Cargo profile. Only Auth is
# replaced. The CLI, Goal, State, Host, Broker, Gate, Setup and tool discovery are real.
if len(sys.argv) > 2:
    packer = Path(sys.argv[2]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='witch-attach-') as directory:
        root = Path(directory)
        stage = root/'bin'
        stage.mkdir()
        with zipfile.ZipFile(witch) as archive:
            components = [name[4:] for name in archive.namelist() if name.startswith('bin/')]
        for name in components:
            if name != 'mrc-auth':
                (stage/name).symlink_to(bin_dir/name)
        auth = stage/'mrc-auth'
        auth.write_text("""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
req = json.load(sys.stdin)
assert Path(req["config"]["directory"]) == Path(os.environ["XDG_DATA_HOME"])/"mrc-witch/auth"
results = {"status": {"accounts": [{"account_id": "fixture", "state": "authenticated"}]},
           "default_get": {"default_account": "fixture"}}
reply = {key: req[key] for key in ("protocol", "version", "trace_id", "request_id")}
reply["result"] = results[req["operation"]]
print(json.dumps(reply))
""")
        auth.chmod(0o700)
        bundle = root/'mrc-witch'
        subprocess.run([packer, stage, bundle, *components], check=True)
        registry = root/'broken/environments.yaml'
        registry.parent.mkdir()
        registry.write_text('broken: [\n')
        for file in ('commands.yaml', 'keybindings.yaml'):
            registry.with_name(file).write_text('broken: [\n')
        env = dict(os.environ, HOME=directory, XDG_CONFIG_HOME=str(root/'c'),
                   XDG_DATA_HOME=str(root/'d'), XDG_STATE_HOME=str(root/'s'),
                   MRC_REGISTRY_PATH=str(registry), MRC_ENTRY_PATH=str(root/'missing'),
                   MRC_SOURCE_HANDOFF=str(root/'missing-handoff'))
        archives = root/'d/mrc-witch/sessions'
        previous = None
        for attempt in range(2):
            result = subprocess.run([bundle], env=env, text=True, input='/detach\n',
                                    capture_output=True, timeout=240)
            assert result.returncode == 0 and 'Fresh Witch session.' in result.stdout, result
            assert registry.read_text() == 'broken: [\n'
            assert not list((root/'d/mrc-witch').glob('release-*'))
            sessions = sorted(archives.iterdir())
            assert len(sessions) == attempt + 1
            current, = [p for p in sessions if p != previous]
            assert re.fullmatch(r'\d{8}T\d{6}\.\d{9}Z-[0-9a-f-]{36}', current.name)
            for name in ('goals.sqlite', 'state.sqlite'):
                database = current/name
                with sqlite3.connect(database.as_uri() + '?mode=ro', uri=True) as db:
                    assert db.execute('PRAGMA quick_check').fetchone() == ('ok',)
            if previous is None:
                previous = current
                (previous/'state.sqlite').write_bytes(b'\0' * 8192)
            else:
                assert (previous/'state.sqlite').read_bytes() == b'\0' * 8192
    print('PASS a second Witch attachment starts with fresh databases after archived State corruption.')
