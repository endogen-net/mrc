#!/usr/bin/env python3
"""Synthetic Run -> Turn -> selected stats socket; built executable protocols only."""
import argparse
import http.server
import json
import pathlib
import socket
import subprocess
import tempfile
import threading
import uuid


class Provider(http.server.BaseHTTPRequestHandler):
    request_bytes = []
    checkpoint = {'type': 'compaction', 'id': 'cp1', 'encrypted_content': 'private-checkpoint'}

    def log_message(self, *_):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers['Content-Length']))
        self.request_bytes.append(len(body))
        assert json.loads(body)['context_management'] == [{'type': 'compaction', 'compact_threshold': 100000}]
        response = {'status': 'completed', 'output': [self.checkpoint,
            {'type': 'message', 'id': 'm1', 'role': 'assistant', 'status': 'completed',
             'content': [{'type': 'output_text', 'text': 'answer', 'annotations': []}]}],
            'input_transformations': [{'type': 'reasoning', 'action': 'removed',
                                       'id': 'rs_fixture', 'reason': 'prefix_mismatch'}],
            'usage': {'input_tokens': 2, 'output_tokens': 1, 'total_tokens': 3}}
        body = ('data: ' + json.dumps({'type': 'response.completed', 'response': response}) + '\n\n').encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    parser = argparse.ArgumentParser()
    for name in ['run', 'turn', 'execute']:
        parser.add_argument('--' + name, required=True, type=pathlib.Path)
    args = parser.parse_args()
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix='mrc-stats-') as directory:
            root = pathlib.Path(directory)
            # Only a test response URL adapter; no sibling implementation imports.
            wrapper = root / 'turn.py'
            wrapper.write_text("import json,subprocess,sys\nr=json.loads(sys.stdin.buffer.readline());r['config']['response_url']=sys.argv[2]\np=subprocess.run([sys.argv[1],'invoke'],input=(json.dumps(r)+'\\n').encode())\nsys.exit(p.returncode)\n")
            credentials = {'access_token': 'synthetic-token', 'expires_at': 4102444800}
            settings = {'model': 'fixture', 'reasoning_effort': 'low', 'reasoning_summary': 'none',
                        'reasoning_context': 'current_turn', 'instructions': 'private instructions'}
            trace = str(uuid.uuid4())
            path = root / 'stats.sock'
            frames, errors, workers = [], [], []
            listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            listener.bind(str(path))
            listener.listen(8)
            listener.settimeout(.1)
            stop = threading.Event()

            def read(connection):
                try:
                    connection.settimeout(5)
                    with connection, connection.makefile('rb') as stream:
                        for line in stream:
                            frame = json.loads(line)
                            assert len(line) < 65536 and frame['trace_id'] == trace
                            assert frame['target_id'] == 'cli.stats' and frame['kind'] == 'data'
                            frames.append(frame)
                except Exception as error:
                    errors.append(str(error))

            def accept():
                while not stop.is_set():
                    try:
                        connection, _ = listener.accept()
                    except socket.timeout:
                        continue
                    worker = threading.Thread(target=read, args=(connection,))
                    workers.append(worker)
                    worker.start()

            receiver = threading.Thread(target=accept)
            receiver.start()
            request = {'protocol': 'mrc-component', 'version': 1, 'trace_id': trace, 'operation': 'run',
                'output_targets': [{'id': 'cli.stats', 'socket_path': str(path), 'select': {
                    'kinds': ['data'], 'components': ['mrc-run', 'mrc-turn'],
                    'surfaces': ['run.stats', 'turn.stats']}}],
                'input': {'history': [], 'items': [{'type': 'message', 'message': {'role': 'user', 'content': 'private prompt'}}]},
                'config': {'credentials': dict(type='snapshot', **credentials), 'settings': settings,
                    'turn_endpoint': {'command': '/usr/bin/python3', 'args': [str(wrapper), str(args.turn.resolve()), f'http://127.0.0.1:{server.server_port}']},
                    'execute_endpoint': {'command': str(args.execute.resolve()), 'args': ['invoke']}}}
            try:
                result = subprocess.run([str(args.run.resolve()), 'invoke'], input=(json.dumps(request)+'\n').encode(), capture_output=True, timeout=30)
            finally:
                stop.set()
                receiver.join()
                listener.close()
                for worker in workers:
                    worker.join()
            assert result.returncode == 0 and not result.stderr, (result.returncode, result.stderr)
            assert json.loads(result.stdout)['result']['result_complete']
            assert not errors and len(frames) == 3, (errors, frames)
            run = next(f['values'][''] for f in frames if f['surface'] == 'run.stats')
            turns = [f['values'][''] for f in frames if f['surface'] == 'turn.stats']
            assert run['turn'] == 1 and run['body']['steering_bytes'] == 0 and run['body']['tool_result_bytes'] == 0, run
            assert run['compact_threshold'] == 100_000 and run['body']['provider_compaction_bytes'] == 0, run
            assert all(t['request_id'] == run['request_id'] for t in turns)
            assert turns[0]['usage'] is None and turns[-1]['usage']['input_tokens'] == 2
            assert turns[-1]['request_bytes'] == Provider.request_bytes[-1]
            assert 'compaction' not in turns[0] and 'reasoning_removed' not in turns[0]
            assert turns[-1]['compaction'] == {
                'items': 1, 'bytes': len(json.dumps(Provider.checkpoint, separators=(',', ':')).encode())}
            assert turns[-1]['reasoning_removed'] == {'prefix_mismatch': 1}
            assert b'private-checkpoint' not in result.stdout
            for secret in ['synthetic-token', 'private instructions', 'private prompt', 'private-checkpoint', 'rs_fixture']:
                assert secret not in json.dumps(frames)
            print('PASS: Run/Turn stats via real output sockets; exact sent bytes, usage, correlation, no content capture.')
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == '__main__':
    main()
