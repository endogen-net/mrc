#!/usr/bin/env python3
"""Opt-in live composition of freshly built executables. Never print raw exchanges."""
import argparse
import base64
import json
import os
import pathlib
import subprocess
import tempfile
import uuid

ROOT = pathlib.Path(__file__).resolve().parents[3] / 'components'
COMPONENTS = [('auth', 'mrc-auth'), ('turn', 'mrc-turn'),
              ('execute', 'mrc-execute'), ('artifact', 'mrc-artifact'),
              ('tools/exec', 'mrc-tool-exec'), ('run', 'mrc-run')]


def target_dir(root, component):
    selected = os.environ.get("CARGO_TARGET_DIR")
    return pathlib.Path(selected) if selected else root / component / "target"


def binary(root, component, name):
    return target_dir(root, component) / "release" / name


def build(root):
    for component, _ in COMPONENTS:
        subprocess.run(['cargo', 'build', '--release', '--locked', '--manifest-path',
                        str(root / component / 'Cargo.toml'), '--target-dir',
                        str(target_dir(root, component))], check=True)


def invoke(binary, request, timeout):
    return subprocess.run([str(binary), 'invoke'],
                          input=(json.dumps(request) + '\n').encode(),
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)


def product(cap, trace_id):
    # A partial product on nonzero exit is not successful completion.
    assert cap.returncode == 0
    envelope = json.loads(cap.stdout)
    assert envelope['protocol'] == 'mrc-component' and envelope['version'] == 1
    assert set(envelope) <= {'protocol', 'version', 'trace_id', 'request_id', 'result'}
    assert envelope['trace_id'] == trace_id
    assert isinstance(envelope['result'], dict)
    return envelope['result']


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--account', required=True)
    p.add_argument('--model', required=True)
    p.add_argument('--reasoning-effort', default='low',
                   choices=['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'])
    a = p.parse_args(argv)
    build(ROOT)
    credentials = None
    auth_trace = str(uuid.uuid4())
    try:
        cap = invoke(binary(ROOT, 'auth', 'mrc-auth'), dict(
            protocol='mrc-component', version=1, trace_id=auth_trace, operation='credentials',
            input=dict(account_id=a.account), config={}), 120)
        auth = product(cap, auth_trace)
        assert auth['account_id'] == a.account
        assert isinstance(auth['access_token'], str) and auth['access_token']
        assert type(auth['expires_at']) is int and auth['expires_at'] >= 0
        credentials = {k: auth[k] for k in ('access_token', 'expires_at')}
        credentials['type'] = 'snapshot'
    except (AssertionError, KeyError, TypeError, ValueError, OSError, subprocess.SubprocessError):
        # Auth stdout, stderr and exception text may contain secrets.
        print(json.dumps(dict(check='credentials', status='failed')))
        return 1
    store = pathlib.Path(tempfile.mkdtemp(prefix='mrc-run-live-'))
    base = dict(credentials=credentials,
                settings=dict(model=a.model, instructions='', reasoning_effort=a.reasoning_effort,
                              reasoning_summary='none', reasoning_context='current_turn'),
                turn_endpoint=dict(command=str(binary(ROOT, 'turn', 'mrc-turn')), args=['invoke']),
                execute_endpoint=dict(command=str(binary(ROOT, 'execute', 'mrc-execute')), args=['invoke']),
                artifact=dict(binary=str(binary(ROOT, 'artifact', 'mrc-artifact')),
                              store_root=str(store), preview=dict(exclude_paths=['discovery', 'tool-calls'])),
                max_turns=3, max_tool_calls=1, request_timeout_seconds=120, tool_timeout_seconds=20)
    for label, prompt, tools, expected in [
        ('plain', 'Reply with exactly MRC RUN LIVE OK.', [], 'MRC RUN LIVE OK'),
        ('tool', "Use the supplied exec tool exactly once to run only printf 'MRC RUN TOOL OK' in the provided current turn files directory, timeout_seconds 10 and max_output_bytes 1024. Then reply with exactly the stdout text. Do not run any other command.",
         [str(binary(ROOT, 'tools/exec', 'mrc-tool-exec'))], 'MRC RUN TOOL OK'),
    ]:
        request = dict(protocol='mrc-component', version=1, trace_id=str(uuid.uuid4()), operation='run',
                       input=dict(history=[], items=[dict(type='message', message=dict(role='user', content=prompt))]),
                       config=dict(base, tool_binaries=tools))
        cap = None
        try:
            cap = invoke(binary(ROOT, 'run', 'mrc-run'), request, 300)
            summary = product(cap, request['trace_id'])
            assert summary['result_complete'] is True
            assert summary['texts'][-1].strip() == expected
            assert summary['tool_calls_completed'] == (1 if tools else 0)
            if tools:
                responses = [e for e in summary['history'] if e['type'] == 'tool_result']
                assert len(responses) == 1
                stream = responses[0]['output']['output']['stdout']
                assert stream['excerpt']['encoding'] == 'base64' and not stream['excerpt']['truncated']
                assert base64.b64decode(stream['excerpt']['data'], validate=True) == expected.encode()
                assert stream['eof'] and stream['read_error'] is None
                assert stream['retained']['complete'] and stream['retained']['write_error'] is None
                assert pathlib.Path(stream['retained']['path']).read_bytes() == expected.encode()
                reference = responses[0]['output']['reference']
                assert pathlib.Path(reference['exchange']['stdout']).is_file()
                assert pathlib.Path(reference['exchange']['request']).is_file()
                assert len(summary['artifacts']) == 2
            print(json.dumps(dict(check=label, status='passed', turns=summary['turns'],
                                  tools=summary['tool_calls_completed'], artifact_count=len(summary['artifacts']))))
        except (AssertionError, KeyError, TypeError, ValueError, OSError, subprocess.SubprocessError):
            print(json.dumps(dict(check=label, status='failed', exit_code=cap.returncode if cap else None)))
            return 1
    print(json.dumps(dict(retained_artifact_root=str(store), artifact_storage='local')))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
