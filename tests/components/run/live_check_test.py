"""Synthetic regression checks for the opt-in live script; no authentication/network."""
import base64
import contextlib
import importlib.util
import io
import json
import pathlib
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('live_check', pathlib.Path(__file__).with_name('live_check.py'))
live = importlib.util.module_from_spec(spec)
spec.loader.exec_module(live)


def capture(result, trace_id, exit_code=0):
    envelope = dict(protocol='mrc-component', version=1, trace_id=trace_id, result=result)
    return subprocess.CompletedProcess([], exit_code, json.dumps(envelope).encode(), b'credential-sentinel')


class LiveCheckTests(unittest.TestCase):
    def execute(self, invoke, root):
        output = io.StringIO()
        with patch.object(live, 'build'), patch.object(live, 'invoke', side_effect=invoke), \
             patch.object(live.tempfile, 'mkdtemp', return_value=str(root)), contextlib.redirect_stdout(output):
            status = live.main(['--account', 'account', '--model', 'fixture'])
        self.assertNotIn('credential-sentinel', output.getvalue())
        return status, [json.loads(line) for line in output.getvalue().splitlines()]

    def test_current_auth_run_protocol_and_nested_tool_evidence(self):
        requests = []
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp)
            raw = root / 'stdout'; raw.write_bytes(b'MRC RUN TOOL OK')
            request_path = root / 'request.json'; request_path.write_text('{}')
            def invoke(binary, request, timeout):
                requests.append(request)
                if request['operation'] == 'credentials':
                    self.assertEqual(request['input'], dict(account_id='account'))
                    self.assertEqual(request['config'], {})
                    return capture(dict(account_id='account', access_token='credential-sentinel', expires_at=9999999999), request['trace_id'])
                self.assertEqual(request['input']['history'], [])
                self.assertEqual(len(request['input']['items']), 1)
                settings = request['config']['settings']
                self.assertEqual(settings, dict(model='fixture', instructions='', reasoning_effort='low',
                                                reasoning_summary='none', reasoning_context='current_turn'))
                self.assertEqual(request['config']['credentials'], dict(type='snapshot', access_token='credential-sentinel', expires_at=9999999999))
                tools = bool(request['config']['tool_binaries'])
                history = []
                if tools:
                    stream = dict(excerpt=dict(encoding='base64', data=base64.b64encode(raw.read_bytes()).decode(), truncated=False),
                                  eof=True, read_error=None, retained=dict(complete=True, write_error=None, path=str(raw)))
                    history = [dict(type='tool_result', output=dict(output=dict(stdout=stream),
                               reference=dict(exchange=dict(stdout=str(raw), request=str(request_path)))))]
                return capture(dict(result_complete=True, texts=['MRC RUN TOOL OK' if tools else 'MRC RUN LIVE OK'],
                                    tool_calls_completed=int(tools), turns=2 if tools else 1,
                                    history=history, artifacts=[{}, {}] if tools else [{}]), request['trace_id'])
            status, summaries = self.execute(invoke, root)
            self.assertEqual(status, 0)
            self.assertEqual(len(requests), 3)
            self.assertEqual([s.get('status') for s in summaries[:2]], ['passed', 'passed'])

    def test_failed_auth_never_invokes_run_or_leaks_partial_credentials(self):
        calls = []
        def invoke(binary, request, timeout):
            calls.append(request)
            return capture(dict(account_id='account', access_token='credential-sentinel', expires_at=9999999999), request['trace_id'], 1)
        with tempfile.TemporaryDirectory() as temp:
            status, summaries = self.execute(invoke, pathlib.Path(temp))
        self.assertEqual(status, 1)
        self.assertEqual(len(calls), 1)
        self.assertEqual(summaries, [dict(check='credentials', status='failed')])

    def test_partial_nonzero_run_is_not_success(self):
        def invoke(binary, request, timeout):
            if request['operation'] == 'credentials':
                return capture(dict(account_id='account', access_token='credential-sentinel', expires_at=9999999999), request['trace_id'])
            return capture(dict(result_complete=True, texts=['MRC RUN LIVE OK'], tool_calls_completed=0), request['trace_id'], 1)
        with tempfile.TemporaryDirectory() as temp:
            status, summaries = self.execute(invoke, pathlib.Path(temp))
        self.assertEqual(status, 1)
        self.assertEqual(summaries, [dict(check='plain', status='failed', exit_code=1)])

    def test_legacy_envelope_and_incomplete_products_are_rejected(self):
        for envelope in [dict(protocol='mrc-component', version=1, status='completed', result={}),
                         dict(protocol='mrc-component', version=1, result=dict(result_complete=False))]:
            def invoke(binary, request, timeout):
                if request['operation'] == 'credentials':
                    return capture(dict(account_id='account', access_token='credential-sentinel', expires_at=9999999999), request['trace_id'])
                return subprocess.CompletedProcess([], 0, json.dumps(envelope).encode(), b'credential-sentinel')
            with tempfile.TemporaryDirectory() as temp:
                status, summaries = self.execute(invoke, pathlib.Path(temp))
            self.assertEqual(status, 1)
            self.assertEqual(summaries[0]['status'], 'failed')

    def test_timeout_reports_only_safe_summary(self):
        def invoke(*args):
            raise subprocess.TimeoutExpired('credential-sentinel', 120, output=b'credential-sentinel')
        with tempfile.TemporaryDirectory() as temp:
            status, summaries = self.execute(invoke, pathlib.Path(temp))
        self.assertEqual(status, 1)
        self.assertEqual(summaries, [dict(check='credentials', status='failed')])

    def test_builds_explicit_fresh_release_targets(self):
        with patch.dict(live.os.environ, {}, clear=True), patch.object(live.subprocess, 'run') as run:
            live.build(pathlib.Path('/suite'))
        self.assertEqual(run.call_count, len(live.COMPONENTS))
        for call, (component, _) in zip(run.call_args_list, live.COMPONENTS):
            self.assertEqual(call.args[0], ['cargo', 'build', '--release', '--locked', '--manifest-path',
                                          '/suite/' + component + '/Cargo.toml', '--target-dir', '/suite/' + component + '/target'])
            self.assertTrue(call.kwargs['check'])

    def test_shared_target_builds_and_binary_paths_agree(self):
        with patch.dict(live.os.environ, {'CARGO_TARGET_DIR': '/cache/mrc-target'}), \
             patch.object(live.subprocess, 'run') as run:
            live.build(pathlib.Path('/suite'))
            for call, (component, name) in zip(run.call_args_list, live.COMPONENTS):
                self.assertEqual(call.args[0][-2:], ['--target-dir', '/cache/mrc-target'])
                self.assertEqual(live.binary(pathlib.Path('/suite'), component, name),
                                 pathlib.Path('/cache/mrc-target/release') / name)


if __name__ == '__main__':
    unittest.main()
