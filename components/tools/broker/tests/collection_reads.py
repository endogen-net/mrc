#!/usr/bin/env python3
"""Private Execute -> Broker-tool -> Gate -> client -> Broker collection reads.
Build tools/broker, broker, runtime-gate and execute, then pass --bins DIRECTORY.
No installed services, profiles, credentials, Host or provider are used.
"""
import argparse
import base64
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
import unittest
import uuid

BINS = None


def encode(value):
    return (json.dumps(value, ensure_ascii=False) + '\n').encode()


class Collections(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='mrc-bc-')
        self.d = Path(self.temp.name)
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(('MRC_ERROR_', 'MRC_EMERGENCY_'))}
        self.env.update(HOME=str(self.d), XDG_STATE_HOME=str(self.d/'state'),
                        XDG_DATA_HOME=str(self.d/'data'), XDG_CONFIG_HOME=str(self.d/'config'))
        self.procs, self.logs = [], []
        self.addCleanup(self.cleanup)
        self.trace = str(uuid.uuid4())
        self.control = self.d/'broker/control.sock'
        self.gate = self.d/'gate.sock'
        self.broker_process = self.start('mrc-broker', ['--directory', self.d/'broker'], self.control)
        config = self.d/'gate.json'
        config.write_text(json.dumps(dict(socket_path=str(self.gate), targets=dict(broker=dict(
            command=str(BINS/'mrc-broker-client'), args=['invoke'], cwd=None)),
            max_connections=8, max_timeout_seconds=300)))
        self.start('mrc-runtime-gate', ['serve', '--config', config], self.gate)
        self.client = dict(broker_socket_path=str(self.control), timeout_seconds=1)
        self.tool = dict(broker=self.client, runtime_gate=dict(socket_path=str(self.gate),
            adapter_binary=str(BINS/'mrc-runtime-invoke')))
        self.execute = dict(paths=[str(BINS/'mrc-tool-broker')],
            runtime=dict(gate_sockets=dict(broker=str(self.gate))),
            tool_config={str(BINS/'mrc-tool-broker'): dict(broker=self.client)})

    def cleanup(self):
        for p in reversed(self.procs):
            if p.poll() is None:
                p.terminate()
            try:
                p.wait(timeout=10)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait(timeout=5)
        for log in self.logs:
            log.close()
        self.temp.cleanup()

    def start(self, name, args, path):
        log = open(self.d/f'log-{len(self.logs)}', 'w+b')
        self.logs.append(log)
        p = subprocess.Popen([str(BINS/name), *map(str, args)], env=self.env, stdout=log, stderr=log)
        self.procs.append(p)
        until = time.monotonic()+10
        while not path.exists():
            self.assertIsNone(p.poll(), Path(log.name).read_text(errors='replace'))
            self.assertLess(time.monotonic(), until)
            time.sleep(.01)
        return p

    def rpc(self, operation, **kw):
        rid = str(uuid.uuid4())
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(5)
            s.connect(str(self.control))
            s.sendall(encode(dict(protocol='mrc-broker', version=8, request_id=rid,
                                 command=dict(operation=operation, **kw))))
            response = json.loads(s.makefile('rb').readline())
        self.assertEqual(response['request_id'], rid)
        return response['reply']

    def invoke(self, name, operation, inp, config, code=0):
        rid = str(uuid.uuid4())
        req = dict(protocol='mrc-component', version=1, trace_id=self.trace,
                   request_id=rid, operation=operation, input=inp, config=config)
        p = subprocess.run([str(BINS/name), 'invoke'], input=encode(req), env=self.env,
                           capture_output=True, timeout=15)
        self.assertEqual(p.returncode, code, (p.stdout, p.stderr))
        product = json.loads(p.stdout) if p.stdout else None
        if product is not None:
            self.assertEqual(product['trace_id'], self.trace)
            self.assertEqual(product['request_id'], rid)
        return product, [json.loads(line) for line in p.stderr.splitlines()]

    def read(self, collection, offset=0, max_bytes=65536, wait_ms=0, target='ordinary', direct=False):
        inp = dict(target_id=target, collection_id=collection, offset=offset,
                   max_bytes=max_bytes, wait_ms=wait_ms)
        name, cfg = ('mrc-broker-client', self.client) if direct else ('mrc-tool-broker', self.tool)
        product, reports = self.invoke(name, 'endpoint_read_collection', inp, cfg)
        self.assertFalse(reports)
        result = product['result']
        self.assertEqual(result['type'], 'collection_read')
        self.assertEqual(result['target_id'], target)
        self.assertEqual(result['collection']['collection_id'], collection)
        self.assertEqual(result['offset'], offset)
        data = base64.b64decode(result['data_base64'], validate=True)
        self.assertLessEqual(len(data), max_bytes)
        self.assertEqual(result['next_offset'], offset+len(data))
        return result, data

    def create(self, bound=1048576):
        reply = self.rpc('open', target_id='ordinary')
        self.assertEqual(reply['type'], 'opened')
        collection = self.rpc('configure_collection', target_id='ordinary', enabled=True,
                              max_bytes=bound)['collection']['collection_id']
        return collection, reply['socket_path']

    def record(self, text):
        return encode(dict(protocol='mrc-output', version=2, trace_id=self.trace, timestamp_ms=1,
            target_id='ordinary', component='fixture', instance_id='fixture', kind='diagnostic',
            surface='diagnostic', values={'': dict(text=text)}))

    def publish(self, ingress, data):
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(ingress)
            s.sendall(data)

    def observed(self, count):
        until = time.monotonic()+5
        while True:
            info = self.rpc('inspect', target_id='ordinary')['endpoint']['collection']
            if info['observed_records'] == count:
                return info
            self.assertLess(time.monotonic(), until)
            time.sleep(.01)

    def assert_failure(self, inp, expected, code=1):
        product, reports = self.invoke('mrc-tool-broker', 'endpoint_read_collection', inp, self.tool, code)
        terminal = [r for r in reports if r.get('disposition') == 'terminal']
        self.assertTrue(terminal, reports)
        self.assertEqual(terminal[-1]['code'], expected, reports)
        if product is not None:
            self.assertFalse(product['result'].get('result_complete', True))

    def test_pages_preserve_original_bytes_and_execute_discovery(self):
        collection, ingress = self.create()
        raw = self.record('日本語🦀\n'*5000) + self.record('second')
        self.assertGreater(len(raw), 65536)
        self.publish(ingress, raw)
        before = self.observed(2)
        _, maximum = self.read(collection)
        self.assertEqual(maximum, raw[:65536])
        # Use a one-byte range inside a multibyte code point: do not decode or discard it.
        start = raw.index('日'.encode())+1
        _, data = self.read(collection, offset=start, max_bytes=1)
        self.assertEqual(data, raw[start:start+1])
        offset, chunks = 0, []
        while offset < len(raw):
            page, data = self.read(collection, offset, max_bytes=32767)
            self.assertTrue(data)
            offset = page['next_offset']
            chunks.append(data)
        self.assertEqual(b''.join(chunks), raw)
        first, _ = self.read(collection, max_bytes=100)
        repeated, _ = self.read(collection, max_bytes=100, direct=True)
        self.assertEqual(first, repeated)
        self.assertEqual(self.rpc('inspect', target_id='ordinary')['endpoint']['collection'], before)
        discovery, reports = self.invoke('mrc-execute', 'describe', {}, self.execute)
        self.assertFalse(reports)
        cfg = dict(self.execute, paths=[], catalog=discovery['result']['discovery']['catalog'])
        inp = dict(target_id='ordinary', collection_id=collection, offset=0, max_bytes=64, wait_ms=0)
        product, reports = self.invoke('mrc-execute', 'execute', dict(calls=[dict(
            id='collection', name='endpoint_read_collection', arguments=inp)]), cfg)
        self.assertFalse(reports)
        call = product['result']['batch']['results'][0]
        self.assertEqual(call['status'], 'completed', call)
        self.assertEqual(base64.b64decode(call['response']['result']['data_base64']), raw[:64])

    def test_wait_includes_configured_timeout_and_new_data_wakes_it(self):
        collection, ingress = self.create()
        # Wait longer than the configured one-second transport timeout.
        started = time.monotonic()
        page, data = self.read(collection, wait_ms=1200)
        self.assertGreaterEqual(time.monotonic()-started, 1.1)
        self.assertEqual(data, b'')
        self.assertIsNone(page['collection']['stopped'])
        raw = self.record('arrived')
        errors = []
        def writer():
            try:
                time.sleep(.3)
                self.publish(ingress, raw)
            except Exception as error:
                errors.append(error)
        thread = threading.Thread(target=writer)
        thread.start()
        try:
            _, data = self.read(collection, wait_ms=3000)
        finally:
            thread.join(timeout=5)
        self.assertFalse(thread.is_alive())
        self.assertFalse(errors)
        self.assertEqual(data, raw)

    def test_loss_facts_and_explicit_errors_without_mutation(self):
        collection, ingress = self.create(bound=800)
        raw = self.record('retained')
        self.publish(ingress, raw+self.record('too large'*200))
        before = self.observed(2)
        page, data = self.read(collection)
        self.assertEqual(data, raw)
        self.assertEqual(page['collection']['stopped'], 'limit')
        self.assertEqual(page['collection']['dropped_records'], 1)
        inp = dict(target_id='ordinary', collection_id=collection, offset=0, max_bytes=100, wait_ms=0)
        self.assert_failure(dict(inp, offset=len(raw)+1), 'invalid_cursor')
        self.assert_failure(dict(inp, collection_id=str(uuid.uuid4())), 'collection_changed')
        self.assert_failure(dict(inp, target_id='missing'), 'not_found')
        for bad in [dict(inp, socket_path='/injected.sock'), dict(inp, max_bytes=0), dict(inp, wait_ms=30001)]:
            self.assert_failure(bad, 'invalid_request', code=2)
        self.assertEqual(self.rpc('inspect', target_id='ordinary')['endpoint']['collection'], before)
        self.assertEqual(self.rpc('list')['target_ids'], ['ordinary'])
        self.rpc('configure_collection', target_id='ordinary', enabled=False)
        self.assert_failure(inp, 'collection_disabled')
        self.assertIsNone(self.rpc('inspect', target_id='ordinary')['endpoint']['collection'])
        self.rpc('configure_collection', target_id='ordinary', enabled=True, max_bytes=800)
        self.assert_failure(inp, 'collection_changed')

    def test_restart_does_not_recreate_or_replay_collection(self):
        collection, _ = self.create()
        self.broker_process.terminate()
        self.broker_process.wait(timeout=10)
        self.start('mrc-broker', ['--directory', self.d/'broker'], self.control)
        inp = dict(target_id='ordinary', collection_id=collection, offset=0, max_bytes=100, wait_ms=0)
        # Endpoint definitions survive restart; collected bytes and opt-in do not.
        self.assertEqual(self.rpc('list')['target_ids'], ['ordinary'])
        self.assert_failure(inp, 'collection_disabled')
        self.assertIsNone(self.rpc('inspect', target_id='ordinary')['endpoint']['collection'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--bins', type=Path, required=True)
    args, remaining = parser.parse_known_args()
    BINS = args.bins.resolve()
    unittest.main(argv=[__file__, *remaining])
