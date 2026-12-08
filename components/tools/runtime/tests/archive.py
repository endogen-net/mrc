#!/usr/bin/env python3
"""Runtime composer failures retrieved from real mrc-error, without a transcript.
Usage: python3 components/tools/runtime/tests/archive.py /absolute/binary/directory
Real Error, Invocation, Host, Broker and Submit; controlled public Host-socket faults.
No credentials or live services. All stores are private and removed on completion.
"""
import base64
import json
import os
from pathlib import Path
import socket
import select
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import uuid

BINS = Path(sys.argv.pop(1)).resolve()
SECRET = 'private-prompt-and-malformed-reply-sentinel'


def rpc(path, request):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(5)
        s.connect(str(path))
        s.sendall((json.dumps(request) + '\n').encode())
        return json.loads(s.makefile('rb').readline(2 * 1024 * 1024))


class Archive(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='mrc-rt-archive-')
        self.d = Path(self.temp.name)
        self.env = {k: v for k, v in os.environ.items() if k not in (
            'MRC_ERROR_SOCKET', 'MRC_ERROR_UPSTREAM', 'MRC_EMERGENCY_RECEIVER')}
        self.env.update(HOME=str(self.d), XDG_CONFIG_HOME=str(self.d/'config'),
                        XDG_STATE_HOME=str(self.d/'state'), XDG_DATA_HOME=str(self.d/'data'))
        self.procs, self.logs, self.threads, self.listeners = [], [], [], []
        self.stop = threading.Event()
        self.addCleanup(self.cleanup)
        self.archive = self.d/'error.sock'
        self.start([BINS/'mrc-error', 'serve', '--socket', self.archive,
                    '--directory', self.d/'store'], self.archive)
        self.actual_host = self.d/'actual-host.sock'
        self.start([BINS/'mrcd', '--socket', self.actual_host,
                    '--queue-database', self.d/'queue.sqlite'], self.actual_host)
        self.broker = self.d/'broker/control.sock'
        self.start([BINS/'mrc-broker', '--directory', self.d/'broker'], self.broker)
        self.host = self.d/'host.sock'
        endpoint = dict(command='/bin/true', args=[])
        self.config = dict(host_socket_path=str(self.host), broker_socket_path=str(self.broker),
            submit_endpoint=endpoint, submission=dict(setup_endpoint=endpoint,
                auth_endpoint=endpoint, consolidate_endpoint=endpoint),
            runtime_directory=str(self.d), actor_id='archive-test-model', timeout_seconds=1, collection_max_bytes=1048576)

    def start(self, args, path):
        log = (self.d/('service-'+str(len(self.logs)))).open('w+b')
        self.logs.append(log)
        process = subprocess.Popen(list(map(str, args)), env=self.env, stdout=log, stderr=log)
        self.procs.append(process)
        deadline = time.monotonic()+5
        while not path.exists():
            self.assertIsNone(process.poll(), Path(log.name).read_text(errors='replace'))
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.01)

    def cleanup(self):
        forced = False
        # Broker unregisters before Host stops. Keep the proxy alive through that
        # cleanup, including its persistent presence connection.
        for process in reversed(self.procs):
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
                forced = True
        self.stop.set()
        for thread in self.threads:
            thread.join(timeout=6)
        alive = any(thread.is_alive() for thread in self.threads)
        for listener in self.listeners:
            listener.close()
        for log in self.logs:
            log.close()
        self.temp.cleanup()
        self.assertFalse(alive, 'Host proxy did not finish')
        self.assertFalse(forced, 'Private service required forced shutdown')

    def error_rpc(self, operation, values):
        request_id = str(uuid.uuid4())
        response = rpc(self.archive, dict(protocol='mrc-error-store', version=1,
            request_id=request_id, operation=operation, input=values))
        self.assertEqual(response['request_id'], request_id)
        self.assertEqual(response['status'], 'ok', response)
        return response['result']

    def retained(self, trace):
        reports = self.error_rpc('list', dict(trace_id=trace))['reports']
        self.assertGreaterEqual(len(reports), 1)
        headers, raw, pending, seen = [], b'', [r['report_id'] for r in reports], set()
        while pending:
            report_id = pending.pop()
            if report_id in seen:
                continue
            seen.add(report_id)
            value = self.error_rpc('get', dict(report_id=report_id))
            headers.append(value['header'])
            pending.extend(value['header'].get('causes', []))
            offset = 0
            while True:
                page = self.error_rpc('read_raw', dict(observation_id=value['observation_id'],
                                                     offset=offset, length=4096))
                data = base64.b64decode(page['data_base64'], validate=True)
                if not data:
                    break
                raw += data
                offset += len(data)
        self.assertGreaterEqual(len(headers), 2, headers)
        self.assertNotIn(SECRET.encode(), raw)
        self.assertNotIn(SECRET, json.dumps(headers))
        return headers

    def invoke(self, operation, values):
        trace, request_id = str(uuid.uuid4()), str(uuid.uuid4())
        request = dict(protocol='mrc-component', version=1, trace_id=trace,
            request_id=request_id, operation=operation, input=values, config=self.config)
        result = subprocess.run([str(BINS/'mrc-observe'), '--error-socket', str(self.archive),
            '--', str(BINS/'mrc-runtime-client'), 'invoke'],
            input=(json.dumps(request)+'\n').encode(), env=self.env,
            capture_output=True, timeout=10)
        # Deliberately do not inspect stdout or the client transcript. The archive
        # alone must identify the operation, request, causes and recovery facts.
        headers = self.retained(trace)
        terminal = next(h for h in headers if h['disposition']=='terminal'
                        and h['component']=='mrc-runtime-client')
        self.assertEqual(terminal['operation'], operation)
        self.assertEqual(terminal['request_id'], request_id)
        by_id = {h['report_id']: h for h in headers}
        self.assertTrue(terminal.get('causes'))
        for cause in terminal['causes']:
            self.assertIn(cause, by_id)
        return headers, terminal

    def retain_owner_report(self, request):
        report_id = str(uuid.uuid4())
        header = dict(protocol='mrc-message', version=2, record='report',
            report_id=report_id, instance_id=str(uuid.uuid4()), timestamp_ms=int(time.time()*1000),
            component='archive-host-fixture', component_version='test', level='error',
            disposition='observation', code='invalid_request',
            message='Controlled admission rejection', facts_version=1,
            facts=dict(phase='admission', effects_uncertain=True),
            trace_id=request['trace_id'], request_id=request['request_id'], operation='submit')
        writer = 'import os,sys;os.write(2,sys.stdin.buffer.read())'
        result = subprocess.run([str(BINS/'mrc-observe'), '--error-socket', str(self.archive),
            '--', sys.executable, '-c', writer], env=self.env,
            input=(json.dumps(header)+'\n').encode(), capture_output=True, timeout=5)
        self.assertEqual(result.returncode, 0)
        return report_id

    def host_reply(self, mode):
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(str(self.host))
        listener.listen()
        listener.settimeout(.1)
        self.listeners.append(listener)
        self.fixture_error = None
        self.received = None
        def connection(client):
            try:
                with client:
                    client.settimeout(5)
                    line = client.makefile('rb').readline()
                    request = json.loads(line)
                    if request.get('command', {}).get('operation') != 'submit':
                        with socket.socket(socket.AF_UNIX) as upstream:
                            upstream.connect(str(self.actual_host))
                            upstream.sendall(line)
                            while not self.stop.is_set():
                                ready, _, _ = select.select([client, upstream], [], [], .1)
                                for source in ready:
                                    data = source.recv(65536)
                                    if not data:
                                        return
                                    (upstream if source is client else client).sendall(data)
                        return
                    self.received = request
                    if mode=='timeout':
                        time.sleep(1.3)
                        return
                    reply = dict(protocol='mrc-host', version=22,
                        request_id=request['request_id'], trace_id=request['trace_id'])
                    if mode=='decode':
                        reply['reply'] = dict(type=SECRET)
                    elif mode=='correlation':
                        reply['request_id'] = str(uuid.uuid4())
                        reply['reply'] = dict(type='submitted', invocation_id=request['trace_id'])
                    elif mode=='reject':
                        reply['reply'] = dict(type='error', code='invalid_request', uncertain=True)
                        reply['report_id'] = self.retain_owner_report(request)
                    client.sendall((json.dumps(reply)+'\n').encode())
            except BaseException as error:
                self.fixture_error = error
        def serve():
            while not self.stop.is_set():
                try:
                    client, _ = listener.accept()
                except socket.timeout:
                    continue
                thread = threading.Thread(target=connection, args=(client,))
                self.threads.append(thread)
                thread.start()
        thread = threading.Thread(target=serve)
        self.threads.append(thread)
        thread.start()

    def test_queue_edit_keeps_target_identity_but_not_replacement_prompt(self):
        queue_id = str(uuid.uuid4())
        self.config['submit_endpoint'] = dict(command=str(BINS/'mrc-submit'), args=[])
        headers, terminal = self.invoke('queue_edit', dict(queue_id=queue_id, number=7, prompt=SECRET))
        self.assertEqual(terminal['facts']['operation_input'], dict(queue_id=queue_id, number=7))
        owner = next(h for h in headers if h['component']=='mrc-submit')
        self.assertIn(owner['report_id'], terminal['causes'])
        self.assertEqual(owner['disposition'], 'terminal')

    def test_missing_dependencies_retain_native_context_and_read_handle(self):
        self.config['broker_socket_path'] = str(self.d/'missing-broker.sock')
        handle = dict(invocation_id=str(uuid.uuid4()), collection_id=str(uuid.uuid4()))
        headers, terminal = self.invoke('runtime_read', dict(handle=handle))
        self.assertEqual(terminal['facts']['handle'], handle)
        observations = [h for h in headers if h['disposition']=='observation'
                        and h['code']=='dependency_io_failed']
        self.assertEqual({h['facts']['service'] for h in observations}, {'host', 'broker'})
        for header in observations:
            facts = header['facts']
            self.assertEqual(facts['phase'], 'connect')
            self.assertEqual(facts['runtime_operation'], 'runtime_read')
            self.assertEqual(facts['timeout_seconds'], 1)
            self.assertFalse(facts['request_write_started'])
            self.assertIsInstance(facts['elapsed_ms'], int)
            self.assertTrue(facts['service_request_id'])
            self.assertTrue(facts['socket_path'])
            self.assertTrue(facts['native']['message'])
            self.assertEqual(facts['native']['kind'], 'NotFound')
            self.assertIsInstance(facts['native']['errno'], int)

    def submit_failure(self, mode):
        self.host_reply(mode)
        headers, terminal = self.invoke('runtime_submit', dict(prompt=SECRET, runtime='archive-fixture'))
        self.assertIsNone(self.fixture_error)
        facts = terminal['facts']
        self.assertEqual(terminal['settlement'], 'uncertain')
        self.assertFalse(facts['submission_confirmed'])
        self.assertFalse(facts['result_complete'])
        self.assertEqual(facts['handle']['invocation_id'], facts['invocation_id'])
        observations = [h for h in headers if h['disposition']=='observation'
                        and h['facts'].get('service')=='host']
        self.assertEqual(len(observations), 1)
        observation = observations[0]
        self.assertTrue(observation['facts']['effects_uncertain'])
        self.assertTrue(observation['facts']['request_write_completed'])
        self.assertEqual(observation['facts']['service_request_id'], self.received['request_id'])
        return observation

    def test_timeout_keeps_uncertainty_phase_policy_and_recovery_identity(self):
        observation = self.submit_failure('timeout')
        facts = observation['facts']
        self.assertEqual(facts['phase'], 'exchange_timeout')
        self.assertEqual(facts['exchange_phase'], 'read_reply')
        self.assertGreaterEqual(facts['elapsed_ms'], 900)
        self.assertIsNone(facts['reply_bytes_received'])  # canceled read, not a false zero

    def test_invalid_reply_keeps_location_but_excludes_private_payload(self):
        facts = self.submit_failure('decode')['facts']
        self.assertEqual(facts['exchange_phase'], 'decode_reply')
        self.assertTrue(facts['validation'])
        self.assertTrue(facts['source_excluded'])
        self.assertGreater(facts['reply_bytes_received'], 0)

    def test_correlation_failure_retains_both_identities(self):
        facts = self.submit_failure('correlation')['facts']
        self.assertNotEqual(facts['service_request_id'], facts['response_request_id'])
        self.assertEqual(facts['expected_trace_id'], facts['response_trace_id'])

    def test_rejection_retains_dependency_code_and_retrievable_owner_cause(self):
        observation = self.submit_failure('reject')
        self.assertEqual(observation['code'], 'dependency_error', observation)
        self.assertEqual(observation['facts']['dependency_code'], 'invalid_request')


if __name__=='__main__':
    unittest.main()
