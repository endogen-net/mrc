#!/usr/bin/env python3
"""Current Gate/adapter acceptance over real AF_UNIX and processes, no credentials.

Gate transport tests intentionally do not reproduce Queue/Understanding semantics.
The previous version-1 cases used retired domain APIs and are not compatibility
requirements. Component-owned domain and tool-route tests remain separate.
"""
import argparse
import base64
import concurrent.futures
import json
import pathlib
import signal
import socket
import subprocess
import tempfile
import threading
import time
import uuid

TRACE = '12345678-1234-4234-8234-123456789abc'
VERSION = 3


def request(operation='opaque', request_id='test'):
    return dict(protocol='mrc-component', version=1, trace_id=TRACE,
                request_id=request_id, operation=operation, input={}, config={})


def envelope(target, req=None, seconds=None):
    return dict(protocol='mrc-runtime-gate', version=VERSION, id=str(uuid.uuid4()),
                target=target, timeout_seconds=seconds, request=req or request())


def exchange(sock, value):
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(15)
        stream.connect(str(sock))
        stream.sendall((json.dumps(value) + '\n').encode())
        raw = bytearray()
        while True:
            part = stream.recv(65536)
            if not part:
                break
            raw.extend(part)
        assert raw.endswith(b'\n') and raw.count(b'\n') == 1, raw[:300]
        reply = json.loads(raw)
        assert reply['protocol'] == 'mrc-runtime-gate' and reply['version'] == VERSION
        assert reply['id'] == value['id'], reply
        return reply


def endpoint(binary, args):
    return dict(command=str(binary), args=list(args), cwd=None)


class Gate:
    def __init__(self, bins, directory, targets, name='gate', maximum=None):
        self.socket = directory / (name + '.sock')
        self.config = directory / (name + '.json')
        self.log_path = directory / (name + '.log')
        self.config.write_text(json.dumps(dict(socket_path=str(self.socket),
            targets=targets, max_connections=8, max_timeout_seconds=maximum, exports=[])))
        self.log = self.log_path.open('wb')
        self.proc = subprocess.Popen([str(bins / 'mrc-runtime-gate'), 'serve',
            '--config', str(self.config)], stdout=self.log, stderr=self.log)
        try:
            until = time.monotonic() + 10
            while True:
                assert self.proc.poll() is None, self.log_path.read_text()
                try:
                    rejected = exchange(self.socket, envelope('absent', seconds=1))
                    assert rejected['failure']['code'] == 'unknown_target', rejected
                    break
                except (FileNotFoundError, ConnectionRefusedError):
                    assert time.monotonic() < until, self.log_path.read_text()
                    time.sleep(.01)
        except BaseException:
            self.close()
            raise

    def close(self):
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGTERM)
        try:
            assert self.proc.wait(timeout=15) == 0, self.log_path.read_text()
        finally:
            self.log.close()


def completed(reply):
    assert reply['failure'] is None, reply
    facts = reply['process']
    assert facts['settled'] and facts['stdout_eof'] and facts['stderr_eof'], reply
    assert reply['observed_reports']['observation_ref']['observation_id']
    assert 'stderr_base64' not in reply  # Evidence stays with Invocation's observer.
    return base64.b64decode(reply['stdout_base64'])


def main(bins):
    passed = []

    def ok(name):
        passed.append(name)
        print('PASS', name, flush=True)

    with tempfile.TemporaryDirectory(prefix='mrc-gate-') as name:
        directory = pathlib.Path(name)
        marker = directory / 'effects'
        bodies = {
            'opaque': "import sys;sys.stdin.readline();sys.stdout.buffer.write(bytes([0,255,10]));sys.stderr.write('opaque diagnostic')",
            'nonzero': "import sys;sys.stdin.readline();sys.exit(7)",
            'echo': "import sys,json;v=json.loads(sys.stdin.readline());print(v['request_id'])",
            'active': "import sys,time;sys.stdin.readline();time.sleep(2.2);print('natural finish')",
            'slow': "import sys,time;sys.stdin.readline();print('receipt',flush=True);time.sleep(30)",
            'large': "import sys;sys.stdin.readline();sys.stdout.buffer.write(b'x'*(17*1024*1024))",
            'held': "import sys,subprocess;sys.stdin.readline();print('receipt',flush=True);subprocess.Popen([sys.executable,'-c','import time;time.sleep(6)'])",
            'effect': f"import sys,pathlib,time;sys.stdin.readline();p=pathlib.Path({str(marker)!r});p.open('a').write('once\\n');time.sleep(30)",
        }
        targets = {key: endpoint('/usr/bin/python3', ['-c', body])
                   for key, body in bodies.items()}
        targets['missing'] = endpoint(directory / 'missing', [])
        gate = Gate(bins, directory, targets)
        try:
            raw = exchange(gate.socket, envelope('opaque'))
            assert completed(raw) == bytes([0, 255, 10])
            nonzero = exchange(gate.socket, envelope('nonzero'))
            assert completed(nonzero) == b'' and nonzero['process']['exit_code'] == 7
            for target, code in [('unknown', 'unknown_target'), ('missing', 'spawn_failed')]:
                rejected = exchange(gate.socket, envelope(target))
                assert rejected['failure']['code'] == code, rejected
                assert not rejected['failure']['effects_uncertain']
                assert rejected['process']['started'] is False
            ok('opaque stdout, observed stderr, nonzero exit and known non-execution')

            def echo(index):
                reply = exchange(gate.socket, envelope('echo', request(request_id=str(index))))
                assert completed(reply) == (str(index) + '\n').encode()

            with concurrent.futures.ThreadPoolExecutor(4) as pool:
                list(pool.map(echo, range(8)))
            ok('concurrent calls retain exact correlation and separate stdout')

            adapter_call = envelope('echo')
            proc = subprocess.run([str(bins / 'mrc-runtime-invoke'), 'invoke'],
                input=(json.dumps(dict(socket_path=str(gate.socket), call=adapter_call)) + '\n').encode(),
                capture_output=True, timeout=15)
            assert proc.returncode == 0, proc.stderr
            reply = json.loads(proc.stdout)
            assert reply['version'] == VERSION and reply['id'] == adapter_call['id']
            assert completed(reply) == b'test\n'
            ok('current native adapter and Gate exchange with no execution deadline')

            assert completed(exchange(gate.socket, envelope('active'))) == b'natural finish\n'
            ok('no active-work deadline when timeout is omitted/null')

            for target, seconds in [('slow', 1), ('large', None)]:
                reply = exchange(gate.socket, envelope(target, seconds=seconds))
                assert reply['failure']['effects_uncertain'] and reply['process']['settled'], reply
                if target == 'slow':
                    assert reply['failure']['code'] == 'timeout'
                    assert base64.b64decode(reply['stdout_base64']) == b'receipt\n'
            ok('explicit deadline and output bound retain uncertainty and reap the leader')

            reply = exchange(gate.socket, envelope('held'))
            assert reply['failure']['code'] == 'post_exit_drain_uncertain', reply
            assert reply['failure']['effects_uncertain']
            assert reply['process']['settled'] and reply['process']['exit_code'] == 0
            assert base64.b64decode(reply['stdout_base64']) == b'receipt\n'
            ok('post-exit held pipes settle without an active-work deadline')

            with socket.socket(socket.AF_UNIX) as stream:
                stream.connect(str(gate.socket))
                stream.sendall((json.dumps(envelope('effect')) + '\n').encode())
                until = time.monotonic() + 5
                while not marker.exists() or marker.read_text() != 'once\n':
                    assert time.monotonic() < until
                    time.sleep(.01)
            # No replay or compensation after losing an acknowledgement. This
            # checks generic dispatch only, not Queue transaction semantics.
            assert completed(exchange(gate.socket, envelope('echo'))) == b'test\n'
            assert marker.read_text() == 'once\n'
            ok('disconnect does not replay or roll back an observed effect')

            limited = Gate(bins, directory, targets, name='limited', maximum=1)
            try:
                for seconds in [None, 2]:
                    reply = exchange(limited.socket, envelope('effect', seconds=seconds))
                    assert reply['failure']['code'] == 'timeout_policy_rejected', reply
                    assert not reply['failure']['effects_uncertain']
                    assert reply['process']['started'] is False
                assert marker.read_text() == 'once\n'
            finally:
                limited.close()
            ok('explicit administrator policy rejects before dispatch without shortening')

            for raw in [b'{}\n', b'{"protocol":"x","protocol":"x"}\n',
                        b'{}', b'x' * (2 * 1024 * 1024 + 1) + b'\n']:
                with socket.socket(socket.AF_UNIX) as stream:
                    stream.settimeout(10)
                    stream.connect(str(gate.socket))
                    try:
                        stream.sendall(raw)
                        stream.shutdown(socket.SHUT_WR)
                        assert stream.recv(1024) == b''
                    except (BrokenPipeError, ConnectionResetError):
                        pass
            ok('malformed, duplicate, truncated and oversized frames do not dispatch')

            listener = socket.socket(socket.AF_UNIX)
            fake = directory / 'fake.sock'
            listener.bind(str(fake))
            listener.listen()
            listener.settimeout(10)
            seen = []

            def wrong_reply():
                with listener.accept()[0] as stream:
                    line = stream.makefile('rb').readline()
                    seen.append(line)
                    reply = dict(protocol='mrc-runtime-gate', version=VERSION, id='wrong',
                        stdout_base64='', process=dict(started=False, settled=False,
                        exit_code=None, signal=None, stdout_eof=False, stderr_eof=False),
                        failure=dict(code='unknown_target', effects_uncertain=False))
                    stream.sendall((json.dumps(reply) + '\n').encode())

            thread = threading.Thread(target=wrong_reply)
            thread.start()
            try:
                req = dict(socket_path=str(fake), call=envelope('echo'))
                proc = subprocess.run([str(bins / 'mrc-runtime-invoke'), 'invoke'],
                    input=(json.dumps(req) + '\n').encode(), capture_output=True, timeout=15)
                assert proc.returncode == 0, proc.stderr
                reply = json.loads(proc.stdout)
                assert reply['failure']['code'] == 'gate_exchange_lost', reply
                assert reply['failure']['effects_uncertain'] and reply['id'] == req['call']['id']
            finally:
                thread.join(timeout=12)
                listener.close()
            assert not thread.is_alive() and len(seen) == 1
            ok('adapter rejects wrong correlation without replay')
        finally:
            gate.close()
    print(json.dumps(dict(passed=passed, count=len(passed))))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--bin-dir', type=pathlib.Path, required=True)
    main(parser.parse_args().bin_dir.resolve())
